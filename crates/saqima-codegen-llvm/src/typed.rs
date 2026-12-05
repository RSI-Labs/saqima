//! Lower canonical Saqima IR to textual LLVM IR and invoke clang.
//!
//! The backend consumes `CanonicalModule` and its structured `IrProgram`; it
//! does not read typed HIR. The `emit_llvm_ir(TypedProgram)` wrapper exists only
//! for callers that have not projected to canonical IR yet and immediately
//! calls `CanonicalModule::from_typed` before lowering.
//!
//! This is a deliberately small but real backend: it emits functions, locals,
//! arithmetic, branches, loops, calls, structs and the print/exit builtins. It
//! rejects features whose ABI/lowering is not implemented yet instead of
//! producing silently wrong code.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use saqima_ast::{BinOp, UnOp};
use saqima_ir::{
    CanonicalModule, IrArm, IrBlock, IrExpr, IrExprKind, IrFunction, IrParam, IrPattern, IrProgram,
    IrStmt,
};
use saqima_typeck::{AssocImpl, LocalId, StructLayout, Ty, TypedProgram};

use crate::{AllocatorMode, CodegenError, CodegenOptions, DebugInfoFormat, OptLevel};

/// Stackful multi-shot continuation runtime, compiled by clang next to the
/// emitted LLVM IR. It is an internal runtime, not a stable ABI.
const MULTISHOT_RUNTIME: &str = include_str!("../runtime/multishot.c");
const TASKS_RUNTIME: &str = include_str!("../runtime/tasks.c");
const STDLIB_RUNTIME: &str = include_str!("../runtime/stdlib.c");

fn write_runtime(
    output: &Path,
    extension: &str,
    source: &str,
) -> Result<std::path::PathBuf, CodegenError> {
    let path = output.with_extension(extension);
    std::fs::write(&path, source).map_err(|error| CodegenError::Io(error.to_string()))?;
    Ok(path)
}

fn write_runtimes(
    output: &Path,
) -> Result<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf), CodegenError> {
    Ok((
        write_runtime(output, "multishot.c", MULTISHOT_RUNTIME)?,
        write_runtime(output, "tasks.c", TASKS_RUNTIME)?,
        write_runtime(output, "stdlib.c", STDLIB_RUNTIME)?,
    ))
}

/// Emit textual LLVM IR from the canonical structured IR.
///
/// This is the IR-native entry point: the backend reads `CanonicalModule`
/// (including its structured `IrProgram`) and never touches typed HIR.
pub fn emit_llvm_ir_from_canonical(
    module: &CanonicalModule,
    options: &CodegenOptions,
) -> Result<String, CodegenError> {
    let mut emitter = Emitter::new(&module.program, options);
    emitter.emit_module()
}

/// Convenience wrapper used by callers that only have typed HIR. It projects
/// the program into canonical IR first, so all code generation still goes
/// through `emit_llvm_ir_from_canonical`.
pub fn emit_llvm_ir(
    program: &TypedProgram,
    options: &CodegenOptions,
) -> Result<String, CodegenError> {
    let canonical = CanonicalModule::from_typed(program);
    emit_llvm_ir_from_canonical(&canonical, options)
}

/// Compile a typed program to an executable using the system `clang`.
pub fn compile_to_executable(
    program: &TypedProgram,
    options: &CodegenOptions,
    output: &Path,
) -> Result<(), CodegenError> {
    let ir = emit_llvm_ir(program, options)?;
    compile_ir_text_to_executable(&ir, options, output)
}

/// Compile already-emitted LLVM IR text to an executable. This is the path
/// used when the codegen query cache serves IR from a previous process.
pub fn compile_ir_text_to_executable(
    ir: &str,
    options: &CodegenOptions,
    output: &Path,
) -> Result<(), CodegenError> {
    validate_debug_format(options)?;
    if options.debug_info && options.emit_debug_symbols && cfg!(target_os = "macos") {
        // ld64 keeps a debug map in the executable and reads DWARF from the
        // object files. Keep a temporary object alive until dsymutil has run.
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let object = output.with_extension(format!("debug-{}-{unique}.o", std::process::id()));
        let ir_path = output.with_extension("ll");
        std::fs::write(&ir_path, ir).map_err(|error| CodegenError::Io(error.to_string()))?;
        compile_ir_text_to_object(ir, options, &object)?;
        preserve_split_dwarf(&object, output);
        let result = link_object_files(std::slice::from_ref(&object), output, options);
        let _ = std::fs::remove_file(&object);
        let _ = std::fs::remove_file(object.with_extension("ll"));
        return result;
    }
    let ir_path = output.with_extension("ll");
    std::fs::write(&ir_path, ir).map_err(|error| CodegenError::Io(error.to_string()))?;
    let (multishot_path, tasks_path, stdlib_path) = write_runtimes(output)?;
    let mut command = Command::new(clang_binary());
    command
        .arg("-x")
        .arg("ir")
        .arg(&ir_path)
        .arg("-x")
        .arg("c")
        .arg(&multishot_path)
        .arg(&tasks_path)
        .arg(&stdlib_path)
        .arg("-o")
        .arg(output)
        .arg(opt_flag(options.opt_level))
        .args(debug_flags(options))
        .push_lto(options)
        .arg("-pthread")
        .arg("-Wno-override-module");
    push_pdb_link_flags(&mut command, options, output);
    push_native_link_flags(&mut command);
    let output_result = command
        .output()
        .map_err(|error| CodegenError::Io(error.to_string()))?;
    if !output_result.status.success() {
        return Err(CodegenError::ClangFailed(format!(
            "clang exited with {}: {}",
            output_result.status,
            String::from_utf8_lossy(&output_result.stderr).trim()
        )));
    }
    Ok(())
}

/// Link one or more textual LLVM IR files into an executable with `clang`.
pub fn link_llvm_ir(
    ir_files: &[std::path::PathBuf],
    output: &Path,
    options: &CodegenOptions,
) -> Result<(), CodegenError> {
    validate_debug_format(options)?;
    if ir_files.is_empty() {
        return Err(CodegenError::Unsupported("no LLVM IR inputs".into()));
    }
    let output_path = output;
    let mut command = Command::new(clang_binary());
    command.arg("-x").arg("ir");
    for file in ir_files {
        command.arg(file);
    }
    let (multishot_path, tasks_path, stdlib_path) = write_runtimes(output)?;
    command
        .arg("-x")
        .arg("c")
        .arg(&multishot_path)
        .arg(&tasks_path)
        .arg(&stdlib_path);
    command
        .arg("-o")
        .arg(output)
        .arg(opt_flag(options.opt_level))
        .args(debug_flags(options))
        .push_lto(options)
        .arg("-pthread")
        .arg("-Wno-override-module");
    push_pdb_link_flags(&mut command, options, output);
    push_native_link_flags(&mut command);
    let output = command
        .output()
        .map_err(|error| CodegenError::Io(error.to_string()))?;
    if !output.status.success() {
        return Err(CodegenError::ClangFailed(format!(
            "clang exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    emit_dsym(output_path, options)
}

/// Merge object files into a single relocatable object.
///
/// This is used by the project incremental linker to cache a prelinked bundle
/// of modules that did not change. The final executable link then receives the
/// bundle plus only the changed module objects.
pub fn link_relocatable_objects(
    object_files: &[std::path::PathBuf],
    output: &Path,
    options: &CodegenOptions,
) -> Result<(), CodegenError> {
    validate_debug_format(options)?;
    if object_files.is_empty() {
        return Err(CodegenError::Unsupported("no object inputs".into()));
    }
    let mut command = Command::new(clang_binary());
    for object in object_files {
        command.arg(object);
    }
    command
        .arg("-r")
        .arg("-o")
        .arg(output)
        .arg(opt_flag(options.opt_level))
        .args(debug_flags(options))
        .push_lto(options)
        .arg("-Wno-override-module")
        .arg("-Wno-unused-command-line-argument");
    let result = command
        .output()
        .map_err(|error| CodegenError::Io(error.to_string()))?;
    if !result.status.success() {
        return Err(CodegenError::ClangFailed(format!(
            "clang -r exited with {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(())
}

/// Link relocatable objects and the multi-shot runtime into an executable.
///
/// This is the project incremental path: unchanged modules reuse cached object
/// files, so clang only links them.
pub fn link_object_files(
    object_files: &[std::path::PathBuf],
    output: &Path,
    options: &CodegenOptions,
) -> Result<(), CodegenError> {
    if object_files.is_empty() {
        return Err(CodegenError::Unsupported("no object inputs".into()));
    }
    let (multishot_path, tasks_path, stdlib_path) = write_runtimes(output)?;
    let debug = options.debug_info && options.emit_debug_symbols && cfg!(target_os = "macos");
    let runtime_objects = if debug {
        Some((
            compile_runtime_object(
                &multishot_path,
                &output.with_extension("multishot.o"),
                options.thin_lto,
            )?,
            compile_runtime_object(
                &tasks_path,
                &output.with_extension("tasks.o"),
                options.thin_lto,
            )?,
            compile_runtime_object(
                &stdlib_path,
                &output.with_extension("stdlib.o"),
                options.thin_lto,
            )?,
        ))
    } else {
        None
    };
    // ld64 only writes the debug map (OSO stabs) for the inputs of a `-r`
    // merged object reliably; bundle module objects first so dsymutil can
    // resolve DWARF from the original object files.
    let debug_bundle = if debug {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let bundle =
            output.with_extension(format!("debug-bundle-{}-{unique}.o", std::process::id()));
        link_relocatable_objects(object_files, &bundle, options)?;
        Some(bundle)
    } else {
        None
    };
    let mut command = Command::new(clang_binary());
    if let Some(bundle) = &debug_bundle {
        command.arg(bundle);
    } else {
        for object in object_files {
            command.arg(object);
        }
    }
    if let Some((multishot_object, tasks_object, stdlib_object)) = &runtime_objects {
        command
            .arg(multishot_object)
            .arg(tasks_object)
            .arg(stdlib_object);
    } else {
        command
            .arg("-x")
            .arg("c")
            .arg(&multishot_path)
            .arg(&tasks_path)
            .arg(&stdlib_path);
    }
    command
        .arg("-o")
        .arg(output)
        .arg(opt_flag(options.opt_level))
        .args(debug_flags(options))
        .push_lto(options)
        .arg("-pthread")
        .arg("-Wno-override-module");
    push_native_link_flags(&mut command);
    let result = command
        .output()
        .map_err(|error| CodegenError::Io(error.to_string()))?;
    if !result.status.success() {
        return Err(CodegenError::ClangFailed(format!(
            "clang exited with {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    let result = emit_dsym(output, options);
    if let Some((multishot_object, tasks_object, stdlib_object)) = &runtime_objects {
        let _ = std::fs::remove_file(multishot_object);
        let _ = std::fs::remove_file(tasks_object);
        let _ = std::fs::remove_file(stdlib_object);
    }
    if let Some(bundle) = &debug_bundle {
        let _ = std::fs::remove_file(bundle);
    }
    result
}

fn compile_runtime_object(
    source: &Path,
    output: &Path,
    thin_lto: bool,
) -> Result<PathBuf, CodegenError> {
    let mut command = Command::new(clang_binary());
    command
        .arg("-c")
        .arg(source)
        .arg("-o")
        .arg(output)
        .arg("-O0")
        .arg("-g0")
        .arg("-Wno-unused-command-line-argument");
    push_native_include_flags(&mut command);
    if thin_lto {
        command.arg("-flto=thin");
    }
    let result = command
        .output()
        .map_err(|error| CodegenError::Io(error.to_string()))?;
    if !result.status.success() {
        return Err(CodegenError::ClangFailed(format!(
            "clang runtime exited with {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(output.to_path_buf())
}

/// Compile a typed program to a relocatable object using the system `clang`.
pub fn compile_ir_to_object(
    program: &TypedProgram,
    options: &CodegenOptions,
    output: &Path,
) -> Result<(), CodegenError> {
    let ir = emit_llvm_ir(program, options)?;
    compile_ir_text_to_object(&ir, options, output)
}

/// Compile already-emitted LLVM IR text to a relocatable object.
pub fn compile_ir_text_to_object(
    ir: &str,
    options: &CodegenOptions,
    output: &Path,
) -> Result<(), CodegenError> {
    validate_debug_format(options)?;
    let ir_path = output.with_extension("ll");
    std::fs::write(&ir_path, ir).map_err(|error| CodegenError::Io(error.to_string()))?;
    let result = Command::new(clang_binary())
        .arg("-x")
        .arg("ir")
        .arg(&ir_path)
        .arg("-c")
        .arg("-o")
        .arg(output)
        .arg(opt_flag(options.opt_level))
        .args(debug_flags(options))
        .push_lto(options)
        .arg("-Wno-override-module")
        .output()
        .map_err(|error| CodegenError::Io(error.to_string()))?;
    if !result.status.success() {
        return Err(CodegenError::ClangFailed(format!(
            "clang exited with {}: {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }
    Ok(())
}

fn target_is_windows(options: &CodegenOptions) -> bool {
    if options.target == "host" || options.target.is_empty() {
        cfg!(target_os = "windows")
    } else {
        options.target.contains("windows")
    }
}

/// Mark generated functions as unwindable so LLVM emits Windows `.pdata` and
/// `.xdata` SEH records. The runtime panic implementation uses setjmp/longjmp;
/// the unwind tables keep the Windows stack walker and debuggers consistent.
fn add_windows_unwind_tables(ir: &str) -> String {
    let mut output = String::with_capacity(ir.len() + 64);
    for line in ir.lines() {
        if line.starts_with("define ") && line.trim_end().ends_with('{') {
            let line = line.trim_end();
            output.push_str(line.trim_end_matches('{').trim_end());
            output.push_str(" #0 {\n");
        } else {
            output.push_str(line);
            output.push('\n');
        }
    }
    output.push_str("\nattributes #0 = { uwtable }\n");
    output
}

fn clang_binary() -> String {
    std::env::var("SAQ_CLANG").unwrap_or_else(|_| "clang".to_string())
}

fn push_native_include_flags(command: &mut Command) {
    for directory in [
        "/opt/homebrew/opt/zstd/include",
        "/opt/homebrew/opt/openssl@3/include",
        "/opt/homebrew/include",
        "/usr/local/include",
        "/usr/include",
    ] {
        if Path::new(directory).is_dir() {
            command.arg(format!("-I{directory}"));
        }
    }
}

fn push_native_link_flags(command: &mut Command) {
    push_native_include_flags(command);
    for directory in [
        "/opt/homebrew/opt/zstd/lib",
        "/opt/homebrew/opt/openssl@3/lib",
        "/opt/homebrew/lib",
        "/usr/local/lib",
        "/usr/lib",
    ] {
        if Path::new(directory).is_dir() {
            command.arg(format!("-L{directory}"));
        }
    }
    command.arg("-lzstd");
    command.arg("-lz");
    command.arg("-lcrypto");
    command.arg("-lcurl");
}

/// Whether a function is a small leaf function that is safe to force-inline.
///
/// The backend otherwise leaves inlining entirely to LLVM's cost model.  Small
/// leaf helpers (hash rounds, buffer getters, arithmetic kernels) are exactly
/// the functions that need to be visible to loop vectorization, but their
/// generated IR can be just expensive enough that LLVM keeps them out of line.
/// Marking only non-public, non-async, contract-free leaf functions avoids
/// recursion and cross-module ABI surprises.
fn should_always_inline(function: &IrFunction) -> bool {
    const MAX_WEIGHT: usize = 512;
    if function.is_public
        || function.is_async
        || function.is_ffi_export
        || function.ffi_contract.is_some()
        || function.plugin.is_some()
        || !function.generic_params.is_empty()
        || !function.requires.is_empty()
        || !function.ensures.is_empty()
    {
        return false;
    }
    let mut weight = 0usize;
    if ir_block_has_call(&function.body, &mut weight) {
        return false;
    }
    weight <= MAX_WEIGHT
}

fn ir_block_has_call(block: &IrBlock, weight: &mut usize) -> bool {
    for statement in &block.stmts {
        *weight += 1;
        if ir_stmt_has_call(statement, weight) {
            return true;
        }
    }
    block
        .tail
        .as_deref()
        .is_some_and(|tail| ir_expr_has_call(tail, weight))
}

fn ir_stmt_has_call(statement: &IrStmt, weight: &mut usize) -> bool {
    match statement {
        IrStmt::Let { init, .. } => init
            .as_ref()
            .is_some_and(|value| ir_expr_has_call(value, weight)),
        IrStmt::Expr(expr) | IrStmt::Return(Some(expr)) => ir_expr_has_call(expr, weight),
        IrStmt::While { cond, body } => {
            ir_expr_has_call(cond, weight) || ir_block_has_call(body, weight)
        }
        IrStmt::Loop { body } => ir_block_has_call(body, weight),
        IrStmt::For { iter, body, .. } => {
            ir_expr_has_call(iter, weight) || ir_block_has_call(body, weight)
        }
        IrStmt::Return(None) | IrStmt::Break | IrStmt::Continue => false,
    }
}

fn ir_expr_has_call(expr: &IrExpr, weight: &mut usize) -> bool {
    *weight += 1;
    match &expr.kind {
        IrExprKind::Call { .. }
        | IrExprKind::IndirectCall { .. }
        | IrExprKind::DynamicCall { .. }
        | IrExprKind::EffectCall { .. } => true,
        IrExprKind::Builtin { args, .. } => args.iter().any(|arg| ir_expr_has_call(arg, weight)),
        IrExprKind::Binary { lhs, rhs, .. } => {
            ir_expr_has_call(lhs, weight) || ir_expr_has_call(rhs, weight)
        }
        IrExprKind::Unary { expr, .. }
        | IrExprKind::Cast { expr }
        | IrExprKind::Await { expr }
        | IrExprKind::CancelTask { task: expr }
        | IrExprKind::Try { expr, .. }
        | IrExprKind::DynCoerce { expr, .. } => ir_expr_has_call(expr, weight),
        IrExprKind::Assign { target, value } => {
            ir_expr_has_call(target, weight) || ir_expr_has_call(value, weight)
        }
        IrExprKind::Field { base, .. } => ir_expr_has_call(base, weight),
        IrExprKind::Index { base, index } => {
            ir_expr_has_call(base, weight) || ir_expr_has_call(index, weight)
        }
        IrExprKind::Array(items) | IrExprKind::EnumInit { fields: items, .. } => {
            items.iter().any(|item| ir_expr_has_call(item, weight))
        }
        IrExprKind::StructInit { fields, .. } => fields
            .iter()
            .any(|(_, value)| ir_expr_has_call(value, weight)),
        IrExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            ir_expr_has_call(cond, weight)
                || ir_block_has_call(then_block, weight)
                || else_branch
                    .as_deref()
                    .is_some_and(|branch| ir_expr_has_call(branch, weight))
        }
        IrExprKind::Match { scrutinee, arms } => {
            ir_expr_has_call(scrutinee, weight)
                || arms.iter().any(|arm| {
                    arm.guard
                        .as_ref()
                        .is_some_and(|guard| ir_expr_has_call(guard, weight))
                        || ir_expr_has_call(&arm.body, weight)
                })
        }
        IrExprKind::Block(block) | IrExprKind::Scope { block } | IrExprKind::Process { block } => {
            ir_block_has_call(block, weight)
        }
        IrExprKind::HandleEffect { handler, body, .. } => {
            ir_expr_has_call(handler, weight) || ir_block_has_call(body, weight)
        }
        IrExprKind::Catch { body, handler, .. } => {
            ir_block_has_call(body, weight) || ir_block_has_call(handler, weight)
        }
        IrExprKind::SpawnTask { call, .. } => ir_expr_has_call(call, weight),
        IrExprKind::Resume { value } => ir_expr_has_call(value, weight),
        IrExprKind::Return(value) => value
            .as_deref()
            .is_some_and(|value| ir_expr_has_call(value, weight)),
        IrExprKind::Unit
        | IrExprKind::Int(_)
        | IrExprKind::Float(_)
        | IrExprKind::Bool(_)
        | IrExprKind::Char(_)
        | IrExprKind::Str(_)
        | IrExprKind::Local(_)
        | IrExprKind::Function(_)
        | IrExprKind::GenericFunction { .. }
        | IrExprKind::Break
        | IrExprKind::Continue
        | IrExprKind::Error => false,
    }
}

fn opt_flag(opt: OptLevel) -> String {
    format!("-O{}", opt.as_str())
}

trait LtoCommand {
    fn push_lto(&mut self, options: &CodegenOptions) -> &mut Self;
}

impl LtoCommand for Command {
    fn push_lto(&mut self, options: &CodegenOptions) -> &mut Self {
        if options.thin_lto {
            self.arg("-flto=thin");
        }
        self
    }
}

fn debug_flags(options: &CodegenOptions) -> Vec<&'static str> {
    if !(options.debug_info && options.emit_debug_symbols) {
        return vec!["-g0"];
    }
    match options.debug_format {
        DebugInfoFormat::Dwarf => vec!["-g"],
        DebugInfoFormat::SplitDwarf => vec!["-g", "-gsplit-dwarf"],
        DebugInfoFormat::Pdb => vec!["-g", "-gcodeview"],
    }
}

fn validate_debug_format(options: &CodegenOptions) -> Result<(), CodegenError> {
    if !(options.debug_info && options.emit_debug_symbols) {
        return Ok(());
    }
    match options.debug_format {
        DebugInfoFormat::Pdb if !cfg!(target_os = "windows") => Err(CodegenError::Unsupported(
            "PDB debug information requires a Windows host/linker".to_string(),
        )),
        DebugInfoFormat::SplitDwarf
            if !cfg!(any(
                target_os = "linux",
                target_os = "android",
                target_os = "freebsd"
            )) =>
        {
            Err(CodegenError::Unsupported(
                "split DWARF requires an ELF target; the host toolchain cannot emit .dwo"
                    .to_string(),
            ))
        }
        _ => Ok(()),
    }
}

fn push_pdb_link_flags(command: &mut Command, options: &CodegenOptions, output: &Path) {
    if options.debug_info
        && options.emit_debug_symbols
        && options.debug_format == DebugInfoFormat::Pdb
    {
        command.args(pdb_link_args(output));
    }
}

/// Split DWARF writes a sibling `.dwo` next to the object. Keep a copy next to
/// the executable so debuggers can resolve the split units after temps vanish.
fn pdb_link_args(output: &Path) -> Vec<String> {
    vec![
        "-Wl,/DEBUG".to_string(),
        format!("-Wl,/PDB:{}", output.with_extension("pdb").display()),
    ]
}

fn preserve_split_dwarf(object: &Path, output: &Path) {
    let dwo = object.with_extension("dwo");
    if dwo.is_file() {
        let _ = std::fs::copy(&dwo, output.with_extension("dwo"));
    }
}

/// Produce a `.dSYM` bundle on macOS. `ld64` stores a debug map, not DWARF,
/// inside executables; dsymutil resolves the map against the object files.
fn emit_dsym(executable: &Path, options: &CodegenOptions) -> Result<(), CodegenError> {
    if !(options.debug_info && options.emit_debug_symbols && cfg!(target_os = "macos")) {
        return Ok(());
    }
    let mut dsym_name = executable.as_os_str().to_os_string();
    dsym_name.push(".dSYM");
    let dsym = std::path::PathBuf::from(dsym_name);
    let output = Command::new("dsymutil")
        .arg(executable)
        .arg("-o")
        .arg(&dsym)
        .output()
        .map_err(|error| CodegenError::Io(format!("dsymutil: {error}")))?;
    if !output.status.success() {
        return Err(CodegenError::ClangFailed(format!(
            "dsymutil exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct Value {
    operand: String,
    ty: Ty,
}

impl Value {
    fn unit() -> Self {
        Self {
            operand: String::new(),
            ty: Ty::Unit,
        }
    }
}

#[derive(Clone)]
enum AsyncSlotKind {
    Value(Ty),
    Index,
}

struct AsyncCtx {
    state_field: String,
    flags: String,
    drop_bits: BTreeMap<LocalId, u32>,
    result_bit: Option<u32>,
    result_ptr: Option<String>,
    done_tag: usize,
    child_ptrs: Vec<String>,
    scope_slots: Vec<String>,
    slots: Vec<(String, AsyncSlotKind)>,
    catch_plans: Vec<AsyncCatchPlan>,
    next_catch: usize,
    poll_labels: Vec<String>,
    resume_labels: Vec<String>,
    pending_labels: Vec<String>,
    next_site: usize,
    next_scope_slot: usize,
    next_slot: usize,
}

struct StructInstance {
    fields: Vec<saqima_typeck::FieldInfo>,
}

struct EnumInstance {
    name: String,
    args: Vec<Ty>,
}

#[derive(Clone)]
struct AsyncCatchPlan {
    state: LocalId,
    handler: String,
    resumable: bool,
}

#[derive(Clone)]
struct AsyncCatchInfo {
    state: LocalId,
    resumable: bool,
}

/// One type's destruction work: an optional custom `Drop` method followed by
/// recursively droppable struct fields.
#[derive(Debug, Clone)]
struct ActiveContract {
    function: String,
    ensures: Vec<IrExpr>,
    result: Option<LocalId>,
}

struct DropPlan {
    method: Option<(String, bool)>,
    fields: Vec<(usize, Ty)>,
    /// Active-variant payload fields as `(byte offset into payload, type)`.
    enum_variants: Vec<Vec<(usize, Ty)>>,
    /// `Box<T>` payload: drop `T`, then deallocate the allocation.
    boxed: Option<Ty>,
    /// Array payload: `(length, element type)`; elements are dropped in a loop.
    array: Option<(usize, Ty)>,
}

#[derive(Clone)]
struct ScopeRef {
    handle: String,
    state_slot: Option<String>,
}

struct Emitter<'a> {
    program: &'a IrProgram,
    options: &'a CodegenOptions,
    out: String,
    globals: Vec<String>,
    strings: Vec<(String, String)>,
    next_temp: usize,
    next_label: usize,
    locals: BTreeMap<LocalId, (String, Ty)>,
    break_targets: Vec<(String, String)>,
    resolved: BTreeMap<String, IrFunction>,
    struct_instances: BTreeMap<String, StructInstance>,
    enum_instances: BTreeMap<String, EnumInstance>,
    vtables: BTreeMap<String, String>,
    vtable_globals: Vec<String>,
    current_ret: Option<Ty>,
    terminated: bool,
    deferred_functions: Vec<String>,
    async_value_wrappers: BTreeMap<String, String>,
    next_continuation: usize,
    debug_metadata: Vec<String>,
    next_metadata: usize,
    debug_file: Option<usize>,
    debug_cu: Option<usize>,
    debug_types: BTreeMap<String, usize>,
    drop_callbacks: BTreeMap<String, String>,
    clone_callbacks: BTreeMap<String, String>,
    /// Current async task ownership flags while generating a poll body.
    active_drop_flags: Option<String>,
    active_drop_bits: BTreeMap<LocalId, u32>,
    scope_stack: Vec<ScopeRef>,
    sync_drop_locals: Option<Vec<(LocalId, Ty)>>,
    sync_active: bool,
    sync_drop_bits: BTreeMap<LocalId, u32>,
    sync_flags: Option<String>,
    sync_block_scopes: Vec<Vec<LocalId>>,
    async_block_scopes: Vec<Vec<LocalId>>,
    async_loop_scope_depths: Vec<usize>,
    loop_scope_depths: Vec<usize>,
    /// Number of active effect-handler frames at each enclosing loop.
    loop_effect_depths: Vec<usize>,
    /// Number of active structured-scope handles at each enclosing loop.
    loop_scope_stack_depths: Vec<usize>,
    /// Number of currently installed effect handler frames.
    effect_depth: usize,
    debug_subprogram: Option<usize>,
    debug_statement_lines: Vec<u32>,
    debug_await_lines: Vec<u32>,
    debug_statement_cursor: usize,
    debug_await_cursor: usize,
    debug_locations: BTreeMap<(usize, u32), usize>,
    debug_async: bool,
    async_catch_depth: usize,
    sync_catch_depth: usize,
    loop_catch_depths: Vec<usize>,
    process_scope_stack: Vec<String>,
    /// Set while emitting a resumable catch handler; `resume` branches here.
    catch_resume_target: Option<String>,
    /// Contract clauses of the function currently being emitted.
    active_contract: Option<ActiveContract>,
}

impl<'a> Emitter<'a> {
    fn new(program: &'a IrProgram, options: &'a CodegenOptions) -> Self {
        Self {
            program,
            options,
            out: String::new(),
            globals: Vec::new(),
            strings: Vec::new(),
            next_temp: 0,
            next_label: 0,
            locals: BTreeMap::new(),
            break_targets: Vec::new(),
            resolved: BTreeMap::new(),
            struct_instances: BTreeMap::new(),
            enum_instances: BTreeMap::new(),
            vtables: BTreeMap::new(),
            vtable_globals: Vec::new(),
            current_ret: None,
            terminated: false,
            deferred_functions: Vec::new(),
            async_value_wrappers: BTreeMap::new(),
            next_continuation: 0,
            debug_metadata: Vec::new(),
            next_metadata: 0,
            debug_file: None,
            debug_cu: None,
            debug_types: BTreeMap::new(),
            drop_callbacks: BTreeMap::new(),
            clone_callbacks: BTreeMap::new(),
            active_drop_flags: None,
            active_drop_bits: BTreeMap::new(),
            scope_stack: Vec::new(),
            sync_drop_locals: None,
            sync_active: false,
            sync_drop_bits: BTreeMap::new(),
            sync_flags: None,
            sync_block_scopes: Vec::new(),
            async_block_scopes: Vec::new(),
            async_loop_scope_depths: Vec::new(),
            loop_scope_depths: Vec::new(),
            loop_effect_depths: Vec::new(),
            loop_scope_stack_depths: Vec::new(),
            effect_depth: 0,
            debug_subprogram: None,
            debug_statement_lines: Vec::new(),
            debug_await_lines: Vec::new(),
            debug_statement_cursor: 0,
            debug_await_cursor: 0,
            debug_locations: BTreeMap::new(),
            debug_async: false,
            async_catch_depth: 0,
            sync_catch_depth: 0,
            loop_catch_depths: Vec::new(),
            process_scope_stack: Vec::new(),
            catch_resume_target: None,
            active_contract: None,
        }
    }

    fn emit_module(&mut self) -> Result<String, CodegenError> {
        let triple = if self.options.target == "host" || self.options.target.is_empty() {
            saqima_abi_target()
        } else {
            self.options.target.clone()
        };
        self.out.push_str("; ModuleID = 'saqima-typed'\n");
        self.out.push_str("source_filename = \"saqima\"\n");
        self.out
            .push_str(&format!("target triple = \"{triple}\"\n\n"));

        if self.options.debug_info {
            if let Some(map) = self.options.debug_map.clone() {
                self.emit_debug_header(&map);
            }
        }
        self.emit_struct_types()?;
        self.resolved = resolve_program(self.program)?;
        self.collect_instantiations()?;
        self.emit_generic_type_defs()?;
        self.emit_async_type_defs()?;

        self.out.push_str(
            "declare i32 @printf(ptr, ...)\ndeclare void @exit(i32)\ndeclare ptr @malloc(i64)\ndeclare void @free(ptr)\n\
             declare ptr @saq_alloc(i64)\n\
             declare void @saq_dealloc(ptr)\n\
             declare ptr @saq_realloc(ptr, i64)\n\
             declare void @saq_ptr_store_i32(ptr, i32)\n\
             declare i32 @saq_ptr_load_i32(ptr)\n\
             declare i64 @saq_allocator_live_bytes()\n\
             declare i64 @saq_allocator_live_count()\n\
             declare void @saq_allocator_configure(i32, i64)\n\
             declare i64 @saq_arena_new()\n\
             declare i64 @saq_arena_alloc(i64, i64)\n\
             declare i64 @saq_arena_used_bytes(i64)\n\
             declare void @saq_arena_reset(i64)\n\
             declare void @saq_arena_free(i64)\n\
             declare i32 @setjmp(ptr) returns_twice\n\
             declare void @saq_panic_push_frame(ptr)\n\
             declare void @saq_panic_pop_frame()\n\
             declare ptr @saq_panic_message()\n\
             declare void @saq_bounds_fail(i64, i64)\n\
             declare void @saq_arith_fail(i32)\n\
             declare i64 @saq_timer_after_ns(i64)\n\
             declare void @saq_timer_free(i64)\n\
             declare i64 @saq_vec_new(i64)\n\
             declare i32 @saq_vec_push(i64, ptr)\n\
             declare i32 @saq_vec_get_into(i64, i64, ptr)\n\
             declare i32 @saq_vec_set(i64, i64, ptr)\n\
             declare i32 @saq_vec_pop_into(i64, ptr)\n\
             declare i64 @saq_vec_len(i64)\n\
             declare i64 @saq_vec_data(i64)\n\
             declare i64 @saq_vec_capacity(i64)\n\
             declare void @saq_vec_clear(i64)\n\
             declare void @saq_vec_truncate(i64, i64)\n\
             declare void @saq_vec_free(i64)\n\
             declare ptr @saq_vec_get_ptr(i64, i64)\n",
        );
        self.out.push('\n');

        let external_signatures: Vec<saqima_typeck::FnSig> =
            if !self.program.external_function_bodies.is_empty()
                || !self.program.external_method_bodies.is_empty()
            {
                self.program
                    .external_function_bodies
                    .values()
                    .chain(self.program.external_method_bodies.values())
                    .map(signature_from_typed)
                    .collect()
            } else {
                self.program
                    .externals
                    .values()
                    .chain(self.program.external_methods.values())
                    .cloned()
                    .collect()
            };
        for signature in &external_signatures {
            if !signature.generic_params.is_empty() {
                continue;
            }
            if matches!(
                signature.name.as_str(),
                "printf" | "exit" | "malloc" | "free"
            ) || self.program.ffi_functions.contains_key(&signature.name)
            {
                continue;
            }
            let params = signature
                .params
                .iter()
                .map(|ty| self.llvm_ty(ty))
                .collect::<Result<Vec<_>, _>>()?
                .join(", ");
            let params = if signature.variadic {
                format!("{params}, ...")
            } else {
                params
            };
            let symbol = symbol(&signature.module, &signature.name);
            if signature.is_async {
                self.out.push_str(&format!(
                    "declare ptr @{symbol}_create({params})\ndeclare i32 @{symbol}_poll(ptr)\ndeclare void @{symbol}_destroy(ptr)\n"
                ));
                if signature.ret != Ty::Unit {
                    let ret = self.llvm_ty(&signature.ret)?;
                    self.out
                        .push_str(&format!("declare {ret} @{symbol}_result(ptr)\n"));
                }
            } else {
                let ret = self.llvm_ret_ty(&signature.ret)?;
                self.out
                    .push_str(&format!("declare {ret} @{symbol}({params})\n"));
            }
        }
        for (name, signature) in &self.program.ffi_functions {
            // These symbols are declared by the runtime preamble above; a
            // second textual declaration is an LLVM redefinition error.
            if matches!(
                name.as_str(),
                "printf" | "exit" | "malloc" | "free" | "saq_timer_after_ns" | "saq_timer_free"
            ) {
                continue;
            }
            let params = signature
                .params
                .iter()
                .map(ffi_llvm_ty)
                .collect::<Result<Vec<_>, _>>()?
                .join(", ");
            let params = if signature.variadic {
                format!("{params}, ...")
            } else {
                params
            };
            let ret = if signature.ret == Ty::Unit {
                "void".to_string()
            } else {
                ffi_llvm_ty(&signature.ret)?
            };
            self.out
                .push_str(&format!("declare {ret} @{name}({params})\n"));
        }
        self.out.push('\n');
        self.emit_effect_runtime();
        self.emit_task_runtime();

        let functions: Vec<IrFunction> = self.resolved.values().cloned().collect();
        for function in &functions {
            if function.is_async {
                self.emit_async_function(function)?;
            } else {
                self.emit_function(function)?;
            }
        }

        for function in std::mem::take(&mut self.deferred_functions) {
            self.out.push_str(&function);
        }
        self.emit_ffi_exports(&functions)?;
        self.emit_plugin_descriptor(&functions)?;
        if !functions.iter().any(|function| function.plugin.is_some()) {
            self.emit_main_wrapper()?;
        }
        self.emit_globals();
        self.emit_debug_tail();

        let ir = self.out.clone();
        if target_is_windows(self.options) {
            Ok(add_windows_unwind_tables(&ir))
        } else {
            Ok(ir)
        }
    }

    fn emit_ffi_exports(&mut self, functions: &[IrFunction]) -> Result<(), CodegenError> {
        let mut exported = BTreeSet::new();
        for function in functions {
            if !function.is_ffi_export {
                continue;
            }
            if !exported.insert(function.name.clone()) {
                return Err(CodegenError::Unsupported(format!(
                    "duplicate C export `{}`",
                    function.name
                )));
            }
            if function.name == "main" {
                return Err(CodegenError::Unsupported(
                    "the `main` function cannot be a C export".into(),
                ));
            }
            if let Some(contract) = &function.ffi_contract {
                if contract.params.len() != function.params.len() {
                    return Err(CodegenError::Unsupported(format!(
                        "C export `{}` has {} ownership entries for {} parameters",
                        function.name,
                        contract.params.len(),
                        function.params.len()
                    )));
                }
            } else if function.params.iter().any(|param| {
                matches!(
                    param.ty,
                    Ty::String | Ty::Str | Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. }
                )
            }) || matches!(
                function.ret,
                Ty::String | Ty::Str | Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. }
            ) {
                return Err(CodegenError::Unsupported(format!(
                    "C export `{}` is missing an explicit ownership/safety contract",
                    function.name
                )));
            }
            let ret = if function.ret == Ty::Unit {
                "void".to_string()
            } else {
                ffi_llvm_ty(&function.ret)?
            };
            let mut declarations = Vec::new();
            let mut arguments = Vec::new();
            for (index, param) in function.params.iter().enumerate() {
                let ty = ffi_llvm_ty(&param.ty)?;
                declarations.push(format!("{ty} %arg{index}"));
                arguments.push(format!("{ty} %arg{index}"));
            }
            let internal = symbol(&function.module, &function.name);
            self.out.push_str(&format!(
                "define {ret} @{}({}) {{\nentry:\n",
                function.name,
                declarations.join(", ")
            ));
            if function.ret == Ty::Unit {
                self.out.push_str(&format!(
                    "  call void @{internal}({})\n  ret void\n}}\n\n",
                    arguments.join(", ")
                ));
            } else {
                self.out.push_str(&format!(
                    "  %result = call {ret} @{internal}({})\n  ret {ret} %result\n}}\n\n",
                    arguments.join(", ")
                ));
            }
        }
        Ok(())
    }

    fn emit_plugin_descriptor(&mut self, functions: &[IrFunction]) -> Result<(), CodegenError> {
        let plugin_functions: Vec<&IrFunction> = functions
            .iter()
            .filter(|function| function.plugin.is_some())
            .collect();
        if plugin_functions.is_empty() {
            return Ok(());
        }
        if plugin_functions.len() > 1 {
            return Err(CodegenError::Unsupported(
                "only one plugin init function can be emitted per module".into(),
            ));
        }
        let init = plugin_functions[0];
        let spec = init
            .plugin
            .as_ref()
            .ok_or_else(|| CodegenError::Unsupported("missing plugin metadata".into()))?;
        if !init.is_ffi_export {
            return Err(CodegenError::Unsupported(format!(
                "plugin init `{}` is not a C export",
                init.name
            )));
        }

        let name_literal = self.string_literal(&spec.name);
        let version_literal = self.string_literal(&spec.version);
        let capability_literals = spec
            .capabilities
            .iter()
            .map(|capability| self.string_literal(capability))
            .collect::<Vec<_>>();
        let capability_pointer = if capability_literals.is_empty() {
            "ptr null".to_string()
        } else {
            self.out.push_str(&format!(
                "@saq_plugin_capabilities = private unnamed_addr constant [{} x ptr] [{}]\n",
                capability_literals.len(),
                capability_literals
                    .iter()
                    .map(|literal| format!("ptr {literal}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            "ptr @saq_plugin_capabilities".to_string()
        };

        let exports = functions
            .iter()
            .filter(|function| {
                function.is_ffi_export
                    && function.name != init.name
                    && spec.shutdown.as_deref() != Some(function.name.as_str())
            })
            .collect::<Vec<_>>();
        let export_pointer = if exports.is_empty() {
            "ptr null".to_string()
        } else {
            let entries = exports
                .iter()
                .map(|function| {
                    let name = self.string_literal(&function.name);
                    let symbol = self.string_literal(&function.name);
                    format!(
                        "{{ ptr, ptr, i32, i32 }} {{ ptr {name}, ptr {symbol}, i32 {}, i32 0 }}",
                        saqima_abi::plugin::PLUGIN_ABI_VERSION
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            self.out.push_str(&format!(
                "@saq_plugin_exports = private unnamed_addr constant [{} x {{ ptr, ptr, i32, i32 }}] [{}]\n",
                exports.len(),
                entries
            ));
            "ptr @saq_plugin_exports".to_string()
        };

        let init_wrapper = "__saq_plugin_init_wrapper";
        self.out.push_str(&format!(
            "define i32 @{init_wrapper}(ptr %host) {{\nentry:\n  %result = call i32 @{}()\n  ret i32 %result\n}}\n\n",
            init.name
        ));
        let shutdown = spec
            .shutdown
            .as_ref()
            .map(|name| format!("ptr @{name}"))
            .unwrap_or_else(|| "ptr null".to_string());
        self.out.push_str(&format!(
            "@saq_plugin_descriptor = global {{ i64, i32, i32, ptr, ptr, ptr, i64, ptr, i64, ptr, ptr }} {{ i64 {}, i32 {}, i32 {}, ptr {}, ptr {}, {}, i64 {}, {}, i64 {}, ptr @{}, {} }}\n\n",
            saqima_abi::plugin::PLUGIN_DESCRIPTOR_MAGIC,
            std::mem::size_of::<saqima_abi::plugin::SaqPluginDescriptorV1>(),
            saqima_abi::plugin::PLUGIN_ABI_VERSION,
            name_literal,
            version_literal,
            capability_pointer,
            capability_literals.len(),
            export_pointer,
            exports.len(),
            init_wrapper,
            shutdown
        ));
        Ok(())
    }

    fn emit_effect_runtime(&mut self) {
        self.out.push_str(
            "declare i32 @saq_multishot_matches(i32, i32)\n\
             declare i64 @saq_fiber_effect(i32, i32, i64, i64, i64, i64)\n\
             declare i64 @saq_resume(i64)\n\
             declare ptr @saq_fiber_new(ptr, ptr, ptr, i32, i32)\n\
             declare i64 @saq_fiber_run(ptr, ptr, ptr)\n\
             declare void @saq_fiber_free(ptr)\n\
             declare i32 @saq_fiber_op(ptr)\n\
             declare i64 @saq_fiber_arg(ptr, i32)\n",
        );
        if !self.options.effect_runtime {
            self.out.push_str(
                "declare void @saq_effect_push(i32, ptr, ptr)\n\
                 declare void @saq_effect_pop()\n\
                 declare ptr @saq_effect_context(i32)\n\
                 declare ptr @saq_effect_slot(i32, i32)\n\
                 declare void @saq_effect_missing(i32)\n\
                 @saq_effect_depth = external thread_local global i32\n\n",
            );
            return;
        }
        self.out.push_str(
            r#"%saq_effect_frame = type { i32, ptr, ptr }

@saq_effect_stack = internal thread_local global [64 x %saq_effect_frame] zeroinitializer
@saq_effect_depth = thread_local global i32 0

define void @saq_effect_push(i32 %id, ptr %ctx, ptr %vtable) {
entry:
  %depth = load i32, ptr @saq_effect_depth
  %full = icmp sge i32 %depth, 64
  br i1 %full, label %full_bb, label %store_bb
full_bb:
  call void @saq_effect_missing(i32 %id)
  unreachable
store_bb:
  %idx = sext i32 %depth to i64
  %frame = getelementptr inbounds [64 x %saq_effect_frame], ptr @saq_effect_stack, i64 0, i64 %idx
  %id_slot = getelementptr inbounds %saq_effect_frame, ptr %frame, i32 0, i32 0
  store i32 %id, ptr %id_slot
  %ctx_slot = getelementptr inbounds %saq_effect_frame, ptr %frame, i32 0, i32 1
  store ptr %ctx, ptr %ctx_slot
  %vt_slot = getelementptr inbounds %saq_effect_frame, ptr %frame, i32 0, i32 2
  store ptr %vtable, ptr %vt_slot
  %next = add i32 %depth, 1
  store i32 %next, ptr @saq_effect_depth
  ret void
}

define void @saq_effect_pop() {
entry:
  %depth = load i32, ptr @saq_effect_depth
  %next = sub i32 %depth, 1
  store i32 %next, ptr @saq_effect_depth
  ret void
}

define ptr @saq_effect_context(i32 %id) {
entry:
  %depth = load i32, ptr @saq_effect_depth
  br label %loop
loop:
  %i = phi i32 [ %depth, %entry ], [ %prev, %next ]
  %done = icmp sle i32 %i, 0
  br i1 %done, label %missing, label %check
check:
  %prev = sub i32 %i, 1
  %idx = sext i32 %prev to i64
  %frame = getelementptr inbounds [64 x %saq_effect_frame], ptr @saq_effect_stack, i64 0, i64 %idx
  %id_slot = getelementptr inbounds %saq_effect_frame, ptr %frame, i32 0, i32 0
  %stored = load i32, ptr %id_slot
  %match = icmp eq i32 %stored, %id
  br i1 %match, label %found, label %next
next:
  br label %loop
found:
  %ctx_slot = getelementptr inbounds %saq_effect_frame, ptr %frame, i32 0, i32 1
  %ctx = load ptr, ptr %ctx_slot
  ret ptr %ctx
missing:
  call void @saq_effect_missing(i32 %id)
  unreachable
}

define ptr @saq_effect_slot(i32 %id, i32 %slot) {
entry:
  %depth = load i32, ptr @saq_effect_depth
  br label %loop
loop:
  %i = phi i32 [ %depth, %entry ], [ %prev, %next ]
  %done = icmp sle i32 %i, 0
  br i1 %done, label %missing, label %check
check:
  %prev = sub i32 %i, 1
  %idx = sext i32 %prev to i64
  %frame = getelementptr inbounds [64 x %saq_effect_frame], ptr @saq_effect_stack, i64 0, i64 %idx
  %id_slot = getelementptr inbounds %saq_effect_frame, ptr %frame, i32 0, i32 0
  %stored = load i32, ptr %id_slot
  %match = icmp eq i32 %stored, %id
  br i1 %match, label %found, label %next
next:
  br label %loop
found:
  %vt_slot = getelementptr inbounds %saq_effect_frame, ptr %frame, i32 0, i32 2
  %vtable = load ptr, ptr %vt_slot
  %slot_idx = sext i32 %slot to i64
  %entry_ptr = getelementptr inbounds ptr, ptr %vtable, i64 %slot_idx
  %function = load ptr, ptr %entry_ptr
  ret ptr %function
missing:
  call void @saq_effect_missing(i32 %id)
  unreachable
}

define void @saq_effect_missing(i32 %id) {
entry:
  call i32 (ptr, ...) @printf(ptr @.fmt_effect_missing, i32 %id)
  call void @exit(i32 101)
  unreachable
}

"#,
        );
    }

    fn emit_task_runtime(&mut self) {
        self.out.push_str(
            "declare ptr @saq_task_spawn(ptr, ptr, ptr, ptr)\n\
             declare ptr @saq_blocking_submit(ptr, ptr, ptr)\n\
             declare i32 @saq_blocking_is_done(ptr)\n\
             declare void @saq_blocking_set_waiter(ptr)\n\
             declare ptr @saq_blocking_take_result(ptr)\n\
             declare void @saq_blocking_result_free(ptr)\n\
             declare i32 @saq_blocking_configure_workers(i32)\n\
             declare i32 @saq_blocking_workers()\n\
             declare ptr @saq_task_join(ptr)\n\
             declare ptr @saq_task_result_fn(ptr)\n\
             declare void @saq_task_destroy(ptr)\n\
             declare i32 @saq_task_is_done(ptr)\n\
             declare i64 @saq_task_try_result_i32(ptr)\n\
             declare i32 @saq_executor_workers()\n\
             declare i32 @saq_executor_configure_workers(i32)\n\
             declare i32 @saq_executor_pending()\n\
             declare i32 @saq_executor_dropped()\n\
             declare i32 @saq_executor_shutdown()\n\
             declare void @saq_timer_sleep_ms(i32)\n\
             declare i32 @saq_task_park_timer(i64)\n\
             declare i32 @saq_task_park()\n\
             declare i64 @saq_waker_current_handle()\n\
             declare i64 @saq_waker_retain_handle(i64)\n\
             declare void @saq_waker_wake_handle(i64)\n\
             declare void @saq_waker_release_handle(i64)\n\
             declare i64 @saq_waker_park_count()\n\
             declare i64 @saq_waker_wake_count()\n\
             declare i32 @saq_task_wait_io(i32, i64, i64)\n\
             declare void @saq_timer_cancel_task(i64, i64)\n\
             declare void @saq_panic(ptr)\n\
             declare void @saq_panic_abort(ptr)\n\
             declare i32 @saq_panic_guard(ptr)\n\
             declare i32 @saq_panic_guard_void(ptr)\n\
             declare i32 @saq_panicked()\n\
             declare i32 @saq_panic_guard_async_i32(ptr, ptr, ptr)\n\
             declare i32 @saq_panic_guard_async_void(ptr, ptr)\ndeclare ptr @saq_scope_begin()\ndeclare void @saq_scope_add(ptr, ptr)\ndeclare void @saq_scope_cancel(ptr)\ndeclare void @saq_scope_end(ptr)\ndeclare ptr @saq_process_scope_begin()\ndeclare void @saq_process_scope_add(ptr, i64)\ndeclare void @saq_process_scope_end(ptr)\n\
             declare i64 @saq_process_spawn(ptr, ptr)\n\
             declare i64 @saq_process_spawn_pty(ptr, ptr)\n\
             declare i64 @saq_process_spawn_pty_argv(ptr, ptr, ptr, ptr)\n\
             declare i64 @saq_process_spawn_argv(ptr, ptr, ptr, ptr)\n\
             declare i64 @saq_process_spawn_vectors(ptr, i64, ptr, i64)\n\
             declare i64 @saq_process_vector_new()\n\
             declare i32 @saq_process_vector_push(i64, ptr)\n\
             declare void @saq_process_vector_free(i64)\n\
             declare i32 @saq_process_pid(i64)\n\
             declare i32 @saq_process_try_read_line(i64)\n\
             declare ptr @saq_process_line(i64)\n\
             declare i32 @saq_process_try_read_stderr_line(i64)\n\
             declare ptr @saq_process_stderr_line(i64)\n\
             declare i32 @saq_process_write_line(i64, ptr)\n\
             declare i32 @saq_process_flush(i64)\n\
             declare void @saq_process_close_stdin(i64)\n\
             declare i32 @saq_process_try_wait_into(i64, ptr)\n\
             declare void @saq_process_free(i64)\n\
             declare i32 @saq_process_cancel(i64, i32)\n\
             declare i32 @saq_process_kill(i64)\n\
             declare i32 @saq_process_exit_code(i64)\n\
             declare i32 @saq_process_termination_signal(i64)\n\
             declare i32 @saq_process_is_running(i64)\n\
             declare i32 @saq_process_signal(i64, i32)\n\
             declare i32 @saq_process_signal_group(i64, i32)\n\
             declare i32 @saq_process_set_pty_size(i64, i32, i32)\n\
             declare i32 @saq_process_pty_rows(i64)\n\
             declare i32 @saq_process_pty_cols(i64)\n\
             declare i32 @saq_process_is_pty(i64)\n\
             declare i64 @saq_unix_listener_new(ptr)\n\
             declare i64 @saq_unix_listener_try_accept(i64)\n\
             declare void @saq_unix_listener_free(i64)\n\
             declare i64 @saq_unix_connect_start(ptr)\n\
             declare i32 @saq_unix_connect_status(i64)\n\
             declare i32 @saq_unix_stream_try_read_line(i64)\n\
             declare i32 @saq_unix_stream_wait_readable(i64, i32)\n\
             declare i32 @saq_unix_stream_wait_writable(i64, i32)\n\
             declare ptr @saq_unix_stream_line(i64)\n\
             declare i32 @saq_unix_stream_write_line(i64, ptr)\n\
             declare i32 @saq_unix_stream_flush(i64)\n\
             declare void @saq_unix_stream_free(i64)\n\
             declare i64 @saq_tcp_listener_new(ptr, i32)\n\
             declare i32 @saq_tcp_listener_port(i64)\n\
             declare i64 @saq_tcp_listener_try_accept(i64)\n\
             declare void @saq_tcp_listener_free(i64)\n\
             declare i64 @saq_tcp_connect_start(ptr, i32)\n\
             declare i32 @saq_tcp_connect_status(i64)\n\
             declare i32 @saq_tcp_stream_try_read_line(i64)\n\
             declare i32 @saq_tcp_stream_wait_readable(i64, i32)\n\
             declare i32 @saq_tcp_stream_wait_writable(i64, i32)\n\
             declare ptr @saq_tcp_stream_line(i64)\n\
             declare i32 @saq_tcp_stream_write_line(i64, ptr)\n\
             declare i32 @saq_tcp_stream_flush(i64)\n\
             declare void @saq_tcp_stream_free(i64)\n\
             declare i32 @saq_str_len(ptr)\n\
             declare i32 @saq_str_eq(ptr, ptr)\n\
             declare i64 @saq_udp_socket_new(ptr, i32)\n\
             declare i32 @saq_udp_socket_port(i64)\n\
             declare i32 @saq_udp_socket_try_recv(i64)\n\
             declare ptr @saq_udp_socket_line(i64)\n\
             declare ptr @saq_udp_socket_peer_host(i64)\n\
             declare i32 @saq_udp_socket_peer_port(i64)\n\
             declare i32 @saq_udp_socket_send_to(i64, ptr, i32, ptr)\n\
             declare i32 @saq_udp_socket_flush(i64)\n\
             declare void @saq_udp_socket_free(i64)\n\
             declare i64 @saq_joinset_generic_new()\n\
             declare void @saq_joinset_generic_push(i64, i64)\n\
             declare i32 @saq_joinset_generic_len(i64)\n\
             declare i64 @saq_joinset_generic_take_done(i64)\n\
             declare i64 @saq_joinset_generic_select_done(i64)\n\
             declare i64 @saq_joinset_generic_select_index_done(i64, ptr)\n\
             declare void @saq_joinset_generic_free(i64)\n\
             declare i64 @saq_joinset_i32_new()\n\
             declare void @saq_joinset_i32_push(i64, i64)\n\
             declare i32 @saq_joinset_i32_len(i64)\n\
             declare i32 @saq_joinset_i32_try_sum_into(i64, ptr)\n\
             declare i32 @saq_joinset_i32_try_select_into(i64, ptr)\n\
             declare void @saq_joinset_i32_free(i64)\n\
             declare i64 @saq_file_open(ptr, ptr)\n\
             declare i32 @saq_file_try_read_line(i64)\n\
             declare ptr @saq_file_line(i64)\n\
             declare i32 @saq_file_write_line(i64, ptr)\n\
             declare i32 @saq_file_flush(i64)\n\
             declare void @saq_file_free(i64)\n\
             declare void @saq_string_free(ptr)\n\
             declare i32 @saq_fs_remove(ptr)\n\
             declare i32 @saq_fs_exists(ptr)\n\
             declare i64 @saq_mpsc_i32_new()\n\
             declare i32 @saq_mpsc_i32_send(i64, i32)\n\
             declare i64 @saq_mpsc_i32_try_recv(i64)\n\
             declare void @saq_mpsc_i32_close(i64)\n\
             declare void @saq_mpsc_i32_free(i64)\n\
             declare i64 @saq_mutex_i32_new(i32)\n\
             declare i32 @saq_mutex_i32_try_lock(i64)\n\
             declare i32 @saq_mutex_i32_lock(i64)\n\
             declare void @saq_mutex_i32_unlock(i64)\n\
             declare i32 @saq_mutex_i32_get(i64)\n\
             declare void @saq_mutex_i32_set(i64, i32)\n\
             declare void @saq_mutex_i32_free(i64)\n\
             declare i64 @saq_rwlock_i32_new(i32)\n\
             declare i32 @saq_rwlock_i32_try_read_lock(i64)\n\
             declare i32 @saq_rwlock_i32_try_write_lock(i64)\n\
             declare void @saq_rwlock_i32_unlock(i64)\n\
             declare i32 @saq_rwlock_i32_get(i64)\n\
             declare void @saq_rwlock_i32_set(i64, i32)\n\
             declare void @saq_rwlock_i32_free(i64)\n\
             declare i64 @saq_semaphore_new(i64)\n\
             declare i32 @saq_semaphore_try_acquire(i64)\n\
             declare void @saq_semaphore_release(i64)\n\
             declare i64 @saq_semaphore_available(i64)\n\
             declare void @saq_semaphore_free(i64)\n\
             declare i64 @saq_semaphore_i32_new(i32)\n\
             declare i32 @saq_semaphore_i32_try_acquire(i64)\n\
             declare void @saq_semaphore_i32_release(i64)\n\
             declare i32 @saq_semaphore_i32_count(i64)\n\
             declare void @saq_semaphore_i32_free(i64)\n\
             declare i64 @saq_bcast_i32_new()\n\
             declare i64 @saq_bcast_i32_subscribe(i64)\n\
             declare i32 @saq_bcast_i32_send(i64, i32)\n\
             declare i64 @saq_bcast_i32_try_recv(i64)\n\
             declare void @saq_bcast_i32_close(i64)\n\
             declare void @saq_bcast_i32_free_hub(i64)\n\
             declare void @saq_bcast_i32_free_rx(i64)\n\
             declare i64 @saq_watch_i32_new(i32)\n\
             declare i64 @saq_watch_i32_subscribe(i64)\n\
             declare void @saq_watch_i32_send(i64, i32)\n\
             declare i64 @saq_watch_i32_try_recv(i64)\n\
             declare void @saq_watch_i32_close(i64)\n\
             declare void @saq_watch_i32_free_hub(i64)\n\
             declare void @saq_watch_i32_free_rx(i64)\n\
             declare i64 @saq_oneshot_i32_new()\n\
             declare i32 @saq_oneshot_i32_send(i64, i32)\n\
             declare i64 @saq_oneshot_i32_try_recv(i64)\n\
             declare void @saq_oneshot_i32_close(i64)\n\
             declare void @saq_oneshot_i32_free(i64)\n\
             declare i64 @saq_mpsc_new()\n\
             declare i32 @saq_mpsc_send(i64, ptr, i64, i64)\n\
             declare i32 @saq_mpsc_try_recv(i64, ptr, i64)\n\
             declare void @saq_mpsc_close(i64)\n\
             declare void @saq_mpsc_free(i64)\n\
             declare i64 @saq_bcast_generic_new()\n\
             declare i64 @saq_bcast_generic_subscribe(i64)\n\
             declare i32 @saq_bcast_generic_send_owned(i64, ptr, i64, i64, i64)\n\
             declare i64 @saq_watch_generic_new_owned(ptr, i64, i64, i64)\n\
             declare void @saq_watch_generic_send_owned(i64, ptr, i64, i64, i64)\n\
             declare i32 @saq_bcast_generic_send(i64, ptr, i64)\n\
             declare i32 @saq_bcast_generic_try_recv(i64, ptr, i64)\n\
             declare void @saq_bcast_generic_close(i64)\n\
             declare void @saq_bcast_generic_free_hub(i64)\n\
             declare void @saq_bcast_generic_free_rx(i64)\n\
             declare i64 @saq_watch_generic_new(ptr, i64)\n\
             declare i64 @saq_watch_generic_subscribe(i64)\n\
             declare void @saq_watch_generic_send(i64, ptr, i64)\n\
             declare i32 @saq_watch_generic_try_recv(i64, ptr, i64)\n\
             declare void @saq_watch_generic_close(i64)\n\
             declare void @saq_watch_generic_free_hub(i64)\n\
             declare void @saq_watch_generic_free_rx(i64)\n\
             declare i64 @saq_mutex_generic_new_owned(ptr, i64, i64, i64)\n\
             declare i32 @saq_mutex_generic_set_owned(i64, ptr, i64, i64)\n\
             declare i64 @saq_rwlock_generic_new_owned(ptr, i64, i64, i64)\n\
             declare i32 @saq_rwlock_generic_set_owned(i64, ptr, i64, i64)\n\
             declare i64 @saq_mutex_generic_new(ptr, i64)\n\
             declare i32 @saq_mutex_generic_try_lock(i64)\n\
             declare i32 @saq_mutex_generic_lock(i64)\n\
             declare void @saq_mutex_generic_unlock(i64)\n\
             declare i32 @saq_mutex_generic_get_into(i64, ptr, i64)\n\
             declare i32 @saq_mutex_generic_set(i64, ptr, i64)\n\
             declare void @saq_mutex_generic_free(i64)\n\
             declare i64 @saq_rwlock_generic_new(ptr, i64)\n\
             declare i32 @saq_rwlock_generic_try_read_lock(i64)\n\
             declare i32 @saq_rwlock_generic_try_write_lock(i64)\n\
             declare void @saq_rwlock_generic_unlock(i64)\n\
             declare i32 @saq_rwlock_generic_get_into(i64, ptr, i64)\n\
             declare i32 @saq_rwlock_generic_set(i64, ptr, i64)\n\
             declare void @saq_rwlock_generic_free(i64)\n\n",
        );
    }

    fn collect_instantiations(&mut self) -> Result<(), CodegenError> {
        let mut queue: Vec<Ty> = Vec::new();
        for info in self.program.structs.values() {
            if info.generic_params.is_empty() {
                for field in &info.fields {
                    queue.push(field.ty.clone());
                }
            }
        }
        for info in self.program.enums.values() {
            if info.generic_params.is_empty() {
                for variant in &info.variants {
                    for field in &variant.fields {
                        queue.push(field.clone());
                    }
                }
            }
        }
        for function in self.resolved.values() {
            collect_function_types(function, &mut queue);
        }
        for signature in self
            .program
            .externals
            .values()
            .chain(self.program.external_methods.values())
        {
            for param in &signature.params {
                queue.push(param.clone());
            }
            queue.push(signature.ret.clone());
        }
        for function in self
            .program
            .external_function_bodies
            .values()
            .chain(self.program.external_method_bodies.values())
            .chain(self.program.external_generic_functions.values())
            .chain(self.program.external_generic_methods.values())
        {
            for param in &function.params {
                queue.push(param.ty.clone());
            }
            queue.push(function.ret.clone());
        }

        while let Some(ty) = queue.pop() {
            self.collect_instance(&ty, &mut queue)?;
        }
        Ok(())
    }

    fn collect_instance(&mut self, ty: &Ty, queue: &mut Vec<Ty>) -> Result<(), CodegenError> {
        match ty {
            Ty::Generic(name, args) => {
                if args.iter().any(contains_type_param) {
                    return Ok(());
                }
                for arg in args {
                    queue.push(arg.clone());
                }
                if name == "Box" {
                    return Ok(());
                }
                let key = generic_type_key(name, args);
                if let Some(info) = self.program.structs.get(name) {
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        self.struct_instances.entry(key)
                    {
                        let fields = instantiate_struct_fields(info, args)?;
                        for field in &fields {
                            queue.push(field.ty.clone());
                        }
                        entry.insert(StructInstance { fields });
                    }
                } else if let Some(info) = self.program.enums.get(name) {
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        self.enum_instances.entry(key)
                    {
                        let variants = instantiate_enum_variants(info, args)?;
                        for variant in &variants {
                            for field in &variant.fields {
                                queue.push(field.clone());
                            }
                        }
                        entry.insert(EnumInstance {
                            name: name.clone(),
                            args: args.clone(),
                        });
                    }
                } else {
                    return Err(CodegenError::Unsupported(format!(
                        "unknown generic type `{name}`"
                    )));
                }
            }
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Array(inner, _) => {
                queue.push(*inner.clone())
            }
            Ty::Fn { params, ret } => {
                for param in params {
                    queue.push(param.clone());
                }
                queue.push(*ret.clone());
            }
            _ => {}
        }
        Ok(())
    }

    fn emit_generic_type_defs(&mut self) -> Result<(), CodegenError> {
        for (key, instance) in &self.struct_instances {
            let fields = instance
                .fields
                .iter()
                .map(|field| self.llvm_ty(&field.ty))
                .collect::<Result<Vec<_>, _>>()?
                .join(", ");
            let name = key.split('<').next().unwrap_or(key);
            let packed = self
                .program
                .structs
                .get(name)
                .is_some_and(|info| info.layout == StructLayout::Packed);
            if packed {
                self.out
                    .push_str(&format!("%struct.{key} = type <{{ {fields} }}>\n"));
            } else {
                self.out
                    .push_str(&format!("%struct.{key} = type {{ {fields} }}\n"));
            }
        }
        for (key, instance) in &self.enum_instances {
            let enum_ty = enum_llvm_type(self.program, &instance.name, &instance.args)?;
            self.out
                .push_str(&format!("%enum.{key} = type {enum_ty}\n"));
        }
        self.out.push('\n');
        Ok(())
    }

    fn emit_struct_types(&mut self) -> Result<(), CodegenError> {
        for (name, info) in &self.program.structs {
            if !info.generic_params.is_empty() {
                continue;
            }
            let fields = info
                .fields
                .iter()
                .map(|field| self.llvm_ty(&field.ty))
                .collect::<Result<Vec<_>, _>>()?
                .join(", ");
            let packed = info.layout == StructLayout::Packed;
            if packed {
                self.out.push_str(&format!(
                    "%struct.{} = type <{{ {} }}>\n",
                    sanitize(name),
                    fields
                ));
            } else {
                self.out.push_str(&format!(
                    "%struct.{} = type {{ {} }}\n",
                    sanitize(name),
                    fields
                ));
            }
        }
        for (name, info) in &self.program.enums {
            if !info.generic_params.is_empty() {
                continue;
            }
            let enum_ty = enum_llvm_type(self.program, name, &[])?;
            self.out
                .push_str(&format!("%enum.{} = type {enum_ty}\n", sanitize(name)));
        }
        self.out.push('\n');
        Ok(())
    }

    fn async_call_target(&self, module: &str, function: &str) -> Option<(String, String, Ty)> {
        let resolved = self
            .resolved
            .values()
            .find(|candidate| {
                candidate.module == module && candidate.name == function && candidate.is_async
            })
            .or_else(|| {
                if function.starts_with("imported_") || function.contains("::") {
                    self.resolved
                        .values()
                        .find(|candidate| {
                            candidate.name == function
                                && candidate.is_async
                                && candidate.module != module
                        })
                        .or_else(|| {
                            self.resolved
                                .values()
                                .find(|candidate| candidate.name == function && candidate.is_async)
                        })
                } else {
                    None
                }
            });
        if let Some(definition) = resolved {
            return Some((
                definition.module.clone(),
                definition.name.clone(),
                definition.ret.clone(),
            ));
        }
        let body = self
            .program
            .external_function_bodies
            .values()
            .chain(self.program.external_method_bodies.values())
            .find(|candidate| {
                candidate.module == module && candidate.name == function && candidate.is_async
            })
            .or_else(|| {
                if function.starts_with("imported_") || function.contains("::") {
                    self.program
                        .external_function_bodies
                        .values()
                        .chain(self.program.external_method_bodies.values())
                        .find(|candidate| {
                            candidate.name == function
                                && candidate.is_async
                                && candidate.module != module
                        })
                        .or_else(|| {
                            self.program
                                .external_function_bodies
                                .values()
                                .chain(self.program.external_method_bodies.values())
                                .find(|candidate| candidate.name == function && candidate.is_async)
                        })
                } else {
                    None
                }
            });
        if let Some(definition) = body {
            return Some((
                definition.module.clone(),
                definition.name.clone(),
                definition.ret.clone(),
            ));
        }
        self.program
            .externals
            .get(function)
            .or_else(|| self.program.external_methods.get(function))
            .filter(|signature| signature.module == module && signature.is_async)
            .map(|signature| {
                (
                    signature.module.clone(),
                    signature.name.clone(),
                    signature.ret.clone(),
                )
            })
    }

    fn async_state_type(&self, function: &IrFunction) -> Result<String, CodegenError> {
        let mut fields = vec!["i32".to_string()];
        for local in &function.locals {
            fields.push(self.llvm_ty(&local.ty)?);
        }
        if !matches!(function.ret, Ty::Unit | Ty::Never) {
            fields.push(self.llvm_ty(&function.ret)?);
        }
        // Initialization/move mask for destructible locals and results. One
        // word covers 32 bits; functions with more droppable locals get
        // additional words.
        for _ in 0..self.async_flags_words(function)? {
            fields.push("i32".to_string());
        }
        let sites = count_async_awaits(&function.body);
        for _ in 0..sites {
            fields.push("ptr".to_string());
        }
        let scopes = count_async_scopes(&function.body);
        for _ in 0..scopes {
            fields.push("ptr".to_string());
        }
        for slot in async_slots(&function.body) {
            match slot {
                AsyncSlotKind::Value(ty) => fields.push(self.llvm_ty(&ty)?),
                AsyncSlotKind::Index => fields.push("i64".to_string()),
            }
        }
        Ok(format!("{{ {} }}", fields.join(", ")))
    }

    fn emit_async_type_defs(&mut self) -> Result<(), CodegenError> {
        let functions: Vec<IrFunction> = self.resolved.values().cloned().collect();
        for function in &functions {
            if !function.is_async {
                continue;
            }
            let base = symbol(&function.module, &function.name);
            let state = self.async_state_type(function)?;
            self.out
                .push_str(&format!("%async.{base} = type {state}\n"));
        }
        self.out.push('\n');
        Ok(())
    }

    fn emit_async_function(&mut self, function: &IrFunction) -> Result<(), CodegenError> {
        self.sync_active = false;
        let base = symbol(&function.module, &function.name);
        let state_ty = format!("%async.{base}");
        self.emit_async_create(function, &base, &state_ty)?;
        self.emit_async_destroy(function, &base, &state_ty)?;
        if !matches!(function.ret, Ty::Unit | Ty::Never) {
            self.emit_async_result(function, &base)?;
        }
        self.emit_async_poll(function, &base, &state_ty)?;
        Ok(())
    }

    fn emit_async_create(
        &mut self,
        function: &IrFunction,
        base: &str,
        state_ty: &str,
    ) -> Result<(), CodegenError> {
        let params = function
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| Ok(format!("{} %arg{index}", self.llvm_ty(&param.ty)?)))
            .collect::<Result<Vec<_>, CodegenError>>()?
            .join(", ");
        let debug = self.debug_helper_metadata(
            function,
            "create",
            &function
                .params
                .iter()
                .map(|param| param.ty.clone())
                .collect::<Vec<_>>(),
            &Ty::Ptr {
                mutable: true,
                inner: Box::new(Ty::Unit),
            },
        )?;
        let dbg = debug
            .as_ref()
            .map(|(subprogram, _, _)| format!(" !dbg !{subprogram}"))
            .unwrap_or_default();
        let start = self.out.len();
        self.out.push_str(&format!(
            "define ptr @{base}_create({params}){dbg} {{\nentry:\n"
        ));
        self.out.push_str(&format!(
            "  %sizeptr = getelementptr {state_ty}, ptr null, i32 1\n  %size = ptrtoint ptr %sizeptr to i64\n  %task = call ptr @malloc(i64 %size)\n"
        ));
        self.out.push_str(&format!(
            "  %tagp = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 0\n  store i32 0, ptr %tagp\n"
        ));
        for info in async_catches(&function.body) {
            let state = info.state;
            let field = 1 + state.0;
            self.out.push_str(&format!(
                "  %catchstate{field} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n  store i32 0, ptr %catchstate{field}\n"
            ));
        }
        for (index, param) in function.params.iter().enumerate() {
            let llvm_ty = self.llvm_ty(&param.ty)?;
            let field = 1 + index;
            self.out.push_str(&format!(
                "  %param{index} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n  store {llvm_ty} %arg{index}, ptr %param{index}\n"
            ));
        }
        let flags_index =
            1 + function.locals.len() + usize::from(!matches!(function.ret, Ty::Unit | Ty::Never));
        let (drop_bits, result_bit) = self.async_drop_layout(function)?;
        let flags_words = flag_word_count(drop_bits.values().copied(), result_bit);
        for word in 0..flags_words {
            self.out.push_str(&format!(
                "  %flagsword{word} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {}\n  store i32 0, ptr %flagsword{word}\n",
                flags_index + word
            ));
        }
        self.out.push_str(&format!(
            "  %flags = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {flags_index}\n"
        ));
        for (index, param) in function.params.iter().enumerate() {
            if let Some(local) = function.locals.get(index) {
                if let Some(bit) = drop_bits.get(&local.id) {
                    let _ = param;
                    self.async_set_flag("%flags", *bit, true);
                }
            }
        }
        let child_base = flags_index + flags_words;
        let sites = count_async_awaits(&function.body);
        for index in 0..sites {
            let field = child_base + index;
            self.out.push_str(&format!(
                "  %child{index} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n  store ptr null, ptr %child{index}\n"
            ));
        }
        let scope_base = child_base + sites;
        let scopes = count_async_scopes(&function.body);
        for index in 0..scopes {
            let field = scope_base + index;
            self.out.push_str(&format!(
                "  %scope{index} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n  store ptr null, ptr %scope{index}\n"
            ));
        }
        let slot_base = scope_base + scopes;
        for (index, slot) in async_slots(&function.body).into_iter().enumerate() {
            let field = slot_base + index;
            self.out.push_str(&format!(
                "  %slot{index} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n"
            ));
            if let AsyncSlotKind::Index = slot {
                self.out
                    .push_str(&format!("  store i64 0, ptr %slot{index}\n"));
            }
        }
        self.out.push_str("  ret ptr %task\n}\n\n");
        if let Some((_, entry, body)) = debug {
            self.attach_debug_to_calls(start, start, Some(entry), Some(body));
        }
        Ok(())
    }

    fn emit_async_destroy(
        &mut self,
        function: &IrFunction,
        base: &str,
        state_ty: &str,
    ) -> Result<(), CodegenError> {
        let (drop_bits, result_bit) = self.async_drop_layout(function)?;
        let flags_index = self.async_flags_index(function);
        let debug = self.debug_helper_metadata(
            function,
            "destroy",
            &[Ty::Ptr {
                mutable: true,
                inner: Box::new(Ty::Unit),
            }],
            &Ty::Unit,
        )?;
        let dbg = debug
            .as_ref()
            .map(|(subprogram, _, _)| format!(" !dbg !{subprogram}"))
            .unwrap_or_default();
        let start = self.out.len();
        self.out.push_str(&format!(
            "define void @{base}_destroy(ptr %task){dbg} {{\nentry:\n"
        ));
        self.emit_async_task_debug(base, function, debug.as_ref())?;
        if drop_bits.is_empty() && result_bit.is_none() {
            self.out
                .push_str("  call void @free(ptr %task)\n  ret void\n}\n\n");
            if let Some((_, entry, body)) = debug {
                self.attach_debug_to_calls(start, start, Some(entry), Some(body));
            }
            return Ok(());
        }
        let flags = self.new_temp();
        self.out.push_str(&format!(
            "  {flags} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {flags_index}\n"
        ));
        let mut ordered = drop_bits
            .iter()
            .map(|(local_id, bit)| (*local_id, *bit))
            .collect::<Vec<_>>();
        ordered.sort_by_key(|(local_id, _)| std::cmp::Reverse(local_id.0));
        for (local_id, bit) in ordered {
            let Some(local) = function.locals.iter().find(|local| local.id == local_id) else {
                continue;
            };
            let slot = self.new_temp();
            self.out.push_str(&format!(
                "  {slot} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {}\n",
                1 + local_id.0
            ));
            let mask_value = self.load_flag_word(&flags, bit);
            self.emit_drop_plan(&slot, &local.ty, &flags, &mask_value, bit)?;
        }
        if let Some(bit) = result_bit {
            let slot = self.new_temp();
            self.out.push_str(&format!(
                "  {slot} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {}\n",
                1 + function.locals.len()
            ));
            let mask_value = self.load_flag_word(&flags, bit);
            self.emit_drop_plan(&slot, &function.ret, &flags, &mask_value, bit)?;
        }
        self.out
            .push_str("  call void @free(ptr %task)\n  ret void\n}\n\n");
        if let Some((_, entry, body)) = debug {
            self.attach_debug_to_calls(start, start, Some(entry), Some(body));
        }
        Ok(())
    }

    fn async_flags_index(&self, function: &IrFunction) -> usize {
        1 + function.locals.len() + usize::from(!matches!(function.ret, Ty::Unit | Ty::Never))
    }

    fn async_flags_words(&self, function: &IrFunction) -> Result<usize, CodegenError> {
        let (bits, result_bit) = self.async_drop_layout(function)?;
        Ok(flag_word_count(bits.values().copied(), result_bit))
    }

    /// GEP one `i32` word out of a flag block. Word 0 uses the base pointer
    /// directly so single-word functions keep the previous IR shape.
    fn flag_word_pointer(&mut self, flags: &str, bit: u32) -> String {
        let word = bit / 32;
        if word == 0 {
            return flags.to_string();
        }
        let pointer = self.new_temp();
        self.out.push_str(&format!(
            "  {pointer} = getelementptr i32, ptr {flags}, i32 {word}\n"
        ));
        pointer
    }

    fn load_flag_word(&mut self, flags: &str, bit: u32) -> String {
        let pointer = self.flag_word_pointer(flags, bit);
        let value = self.new_temp();
        self.out
            .push_str(&format!("  {value} = load i32, ptr {pointer}\n"));
        value
    }

    fn async_drop_layout(
        &self,
        function: &IrFunction,
    ) -> Result<(BTreeMap<LocalId, u32>, Option<u32>), CodegenError> {
        let mut bits = BTreeMap::new();
        let mut next = 0u32;
        let aliased = box_get_aliased_locals(&function.body);
        for local in &function.locals {
            if aliased.contains(&local.id)
                || Some(local.id) == function.contract_result
                || self.drop_plan(&local.ty).is_none()
            {
                continue;
            }
            bits.insert(local.id, next);
            next += 1;
        }
        let result_bit = if !matches!(function.ret, Ty::Unit | Ty::Never)
            && self.drop_plan(&function.ret).is_some()
        {
            let bit = next;
            next += 1;
            Some(bit)
        } else {
            None
        };
        let _ = next;
        Ok((bits, result_bit))
    }

    fn async_set_flag(&mut self, flags: &str, bit: u32, value: bool) {
        let pointer = self.flag_word_pointer(flags, bit);
        let mask = 1i32 << (bit % 32);
        let current = self.new_temp();
        let updated = self.new_temp();
        self.out
            .push_str(&format!("  {current} = load i32, ptr {pointer}\n"));
        if value {
            self.out
                .push_str(&format!("  {updated} = or i32 {current}, {mask}\n"));
        } else {
            let clear = !mask;
            self.out
                .push_str(&format!("  {updated} = and i32 {current}, {clear}\n"));
        }
        self.out
            .push_str(&format!("  store i32 {updated}, ptr {pointer}\n"));
    }

    fn async_conditional_drop(
        &mut self,
        flags: &str,
        mask_value: &str,
        bit: u32,
        slot: &str,
        drop_symbol: &str,
        is_async: bool,
    ) {
        let drop_label = self.new_label();
        let skip_label = self.new_label();
        let mask = 1i32 << (bit % 32);
        let selected = self.new_temp();
        let present = self.new_temp();
        self.out.push_str(&format!(
            "  {selected} = and i32 {mask_value}, {mask}\n  {present} = icmp ne i32 {selected}, 0\n  br i1 {present}, label %{drop_label}, label %{skip_label}\n{drop_label}:\n"
        ));
        if is_async {
            let poll = self.new_label();
            let done = self.new_label();
            let handle = self.new_temp();
            let status = self.new_temp();
            let ready = self.new_temp();
            self.out.push_str(&format!(
                "  {handle} = call ptr @{drop_symbol}_create(ptr {slot})\n  br label %{poll}\n{poll}:\n  {status} = call i32 @{drop_symbol}_poll(ptr {handle})\n  {ready} = icmp eq i32 {status}, 1\n  br i1 {ready}, label %{done}, label %{poll}\n{done}:\n  call void @{drop_symbol}_destroy(ptr {handle})\n"
            ));
        } else {
            self.out
                .push_str(&format!("  call void @{drop_symbol}(ptr {slot})\n"));
        }
        self.out
            .push_str(&format!("  br label %{skip_label}\n{skip_label}:\n"));
        let _ = flags;
    }

    /// Find the custom `Drop` method for a concrete type.
    ///
    /// `program_method_key` returns `Wrapper<T>::drop` for a generic impl; when
    /// the method still has generic parameters, look for the monomorphized body
    /// produced by `seed_drop_specializations`.
    fn custom_drop_method(&self, ty: &Ty) -> Option<(String, bool)> {
        if !matches!(ty, Ty::Struct(_) | Ty::Generic(_, _) | Ty::Enum(_)) {
            return None;
        }
        let key = program_method_key(self.program, ty, "drop")?;
        let pattern = key.strip_suffix("::drop")?;
        if !self
            .program
            .trait_impls
            .contains(&format!("Drop|{pattern}"))
        {
            return None;
        }
        let method = program_method(self.program, &key)?;
        if method.generic_params.is_empty() {
            return Some((symbol(&method.module, &key), method.is_async));
        }
        let Ty::Generic(_, args) = ty else {
            return None;
        };
        if args.iter().any(contains_type_param) {
            return None;
        }
        let specialized =
            specialized_function_name(&method.module, &key, args, &self.program.module);
        let function = self.resolved.get(&specialized)?;
        if !function.generic_params.is_empty() {
            return None;
        }
        Some((symbol(&function.module, &specialized), function.is_async))
    }

    /// Recursive destruction plan for a concrete type. A type needs glue when
    /// it has a custom `Drop` impl or when any struct field needs glue.
    fn drop_plan(&self, ty: &Ty) -> Option<DropPlan> {
        if let Ty::Generic(name, args) = ty {
            if name == "Box" && args.len() == 1 {
                return Some(DropPlan {
                    method: None,
                    fields: Vec::new(),
                    enum_variants: Vec::new(),
                    boxed: Some(args[0].clone()),
                    array: None,
                });
            }
        }
        if let Ty::Array(element, len) = ty {
            if self.drop_plan(element).is_some() {
                return Some(DropPlan {
                    method: None,
                    fields: Vec::new(),
                    enum_variants: Vec::new(),
                    boxed: None,
                    array: Some((*len, (**element).clone())),
                });
            }
            return None;
        }
        let method = self.custom_drop_method(ty);
        let mut fields = Vec::new();
        let mut enum_variants = Vec::new();
        let (name, args) = match ty {
            Ty::Struct(name) | Ty::Enum(name) => (name.as_str(), Vec::new()),
            Ty::Generic(name, args) => (name.as_str(), args.clone()),
            _ => ("", Vec::new()),
        };
        if let Some(info) = self.program.structs.get(name) {
            if let Ok(instantiated) = instantiate_struct_fields(info, &args) {
                for field in instantiated {
                    if self.drop_plan(&field.ty).is_some() {
                        fields.push((field.index, field.ty));
                    }
                }
            }
        } else if let Some(info) = self.program.enums.get(name) {
            let _ = info;
            let (_, _, layouts) = enum_payload_layout(self.program, name, &args).ok()?;
            for layout in layouts {
                let variant = layout
                    .into_iter()
                    .filter(|(ty, _)| self.drop_plan(ty).is_some())
                    .map(|(ty, offset)| (offset, ty))
                    .collect::<Vec<_>>();
                enum_variants.push(variant);
            }
        }
        if method.is_none() && fields.is_empty() && enum_variants.iter().all(Vec::is_empty) {
            None
        } else {
            Some(DropPlan {
                method,
                fields,
                enum_variants,
                boxed: None,
                array: None,
            })
        }
    }

    fn drop_callback(&mut self, ty: &Ty) -> Result<Option<String>, CodegenError> {
        if self.drop_plan(ty).is_none() {
            return Ok(None);
        }
        let key = ty_tag(ty);
        if let Some(name) = self.drop_callbacks.get(&key) {
            return Ok(Some(name.clone()));
        }
        let name = format!("__saq_drop_{}", sanitize(&key));
        self.drop_callbacks.insert(key, name.clone());
        let saved_out = std::mem::take(&mut self.out);
        let saved_terminated = self.terminated;
        self.terminated = false;
        self.out.push_str(&format!(
            "define internal void @{name}(ptr %value) {{\nentry:\n"
        ));
        self.emit_drop_plan("%value", ty, "null", "-1", 0)?;
        self.out.push_str("  ret void\n}\n\n");
        let function = std::mem::take(&mut self.out);
        self.deferred_functions.push(function);
        self.out = saved_out;
        self.terminated = saved_terminated;
        Ok(Some(name))
    }

    fn custom_clone_method(&self, ty: &Ty) -> Option<String> {
        if !matches!(ty, Ty::Struct(_) | Ty::Generic(_, _) | Ty::Enum(_)) {
            return None;
        }
        let key = program_method_key(self.program, ty, "clone_into")?;
        let pattern = key.strip_suffix("::clone_into")?;
        if !self
            .program
            .trait_impls
            .contains(&format!("Clone|{pattern}"))
        {
            return None;
        }
        let method = program_method(self.program, &key)?;
        if method.generic_params.is_empty() {
            return Some(symbol(&method.module, &key));
        }
        let Ty::Generic(_, args) = ty else {
            return None;
        };
        if args.iter().any(contains_type_param) {
            return None;
        }
        let specialized =
            specialized_function_name(&method.module, &key, args, &self.program.module);
        let function = self.resolved.get(&specialized)?;
        if !function.generic_params.is_empty() {
            return None;
        }
        Some(symbol(&function.module, &specialized))
    }

    fn clone_callback(&mut self, ty: &Ty) -> Result<Option<String>, CodegenError> {
        let Some(method) = self.custom_clone_method(ty) else {
            return Ok(None);
        };
        let key = format!("clone:{}", ty_tag(ty));
        if let Some(name) = self.clone_callbacks.get(&key) {
            return Ok(Some(name.clone()));
        }
        let name = format!("__saq_clone_{}", sanitize(&ty_tag(ty)));
        self.clone_callbacks.insert(key, name.clone());
        let saved_out = std::mem::take(&mut self.out);
        let saved_terminated = self.terminated;
        self.terminated = false;
        self.out.push_str(&format!(
            "define internal void @{name}(ptr %out, ptr %value) {{\nentry:\n  call void @{method}(ptr %value, ptr %out)\n  ret void\n}}\n\n"
        ));
        let function = std::mem::take(&mut self.out);
        self.deferred_functions.push(function);
        self.out = saved_out;
        self.terminated = saved_terminated;
        Ok(Some(name))
    }

    fn emit_drop_plan(
        &mut self,
        slot: &str,
        ty: &Ty,
        flags: &str,
        mask_value: &str,
        bit: u32,
    ) -> Result<(), CodegenError> {
        let Some(plan) = self.drop_plan(ty) else {
            return Ok(());
        };
        if let Some(pointee) = plan.boxed {
            let pointer = self.new_temp();
            self.out
                .push_str(&format!("  {pointer} = load ptr, ptr {slot}\n"));
            let mask = 1i32 << (bit % 32);
            let selected = self.new_temp();
            let present = self.new_temp();
            let drop_label = self.new_label();
            let free_label = self.new_label();
            let done_label = self.new_label();
            self.out.push_str(&format!(
                "  {selected} = and i32 {mask_value}, {mask}\n  {present} = icmp ne i32 {selected}, 0\n  br i1 {present}, label %{drop_label}, label %{done_label}\n{drop_label}:\n"
            ));
            let is_null = self.new_temp();
            self.out.push_str(&format!(
                "  {is_null} = icmp eq ptr {pointer}, null\n  br i1 {is_null}, label %{done_label}, label %{free_label}\n{free_label}:\n"
            ));
            if self.drop_plan(&pointee).is_some() {
                if let Some(callback) = self.drop_callback(&pointee)? {
                    self.out
                        .push_str(&format!("  call void @{callback}(ptr {pointer})\n"));
                }
            }
            self.out.push_str(&format!(
                "  call void @saq_dealloc(ptr {pointer})\n  br label %{done_label}\n{done_label}:\n"
            ));
            return Ok(());
        }
        if let Some((drop_symbol, is_async)) = plan.method {
            self.async_conditional_drop(flags, mask_value, bit, slot, &drop_symbol, is_async);
        }
        if let Some((len, element_ty)) = plan.array {
            let array_ty = self.llvm_ty(ty)?;
            let index_slot = self.new_temp();
            let cond_label = self.new_label();
            let body_label = self.new_label();
            let exit_label = self.new_label();
            self.out.push_str(&format!(
                "  {index_slot} = alloca i64\n  store i64 0, ptr {index_slot}\n  br label %{cond_label}\n{cond_label}:\n"
            ));
            let index = self.new_temp();
            let condition = self.new_temp();
            self.out.push_str(&format!(
                "  {index} = load i64, ptr {index_slot}\n  {condition} = icmp ult i64 {index}, {len}\n  br i1 {condition}, label %{body_label}, label %{exit_label}\n{body_label}:\n"
            ));
            let element_slot = self.new_temp();
            self.out.push_str(&format!(
                "  {element_slot} = getelementptr inbounds {array_ty}, ptr {slot}, i64 0, i64 {index}\n"
            ));
            self.emit_drop_plan(&element_slot, &element_ty, flags, mask_value, bit)?;
            let next = self.new_temp();
            self.out.push_str(&format!(
                "  {next} = add i64 {index}, 1\n  store i64 {next}, ptr {index_slot}\n  br label %{cond_label}\n{exit_label}:\n"
            ));
        }
        for (index, field_ty) in plan.fields {
            if self.drop_plan(&field_ty).is_none() {
                continue;
            }
            let llvm_ty = self.llvm_ty(ty)?;
            let field_slot = self.new_temp();
            self.out.push_str(&format!(
                "  {field_slot} = getelementptr inbounds {llvm_ty}, ptr {slot}, i32 0, i32 {index}\n"
            ));
            self.emit_drop_plan(&field_slot, &field_ty, flags, mask_value, bit)?;
        }
        if plan.enum_variants.iter().any(|variant| !variant.is_empty()) {
            let enum_ty = self.llvm_ty(ty)?;
            let tag_ptr = self.new_temp();
            let tag = self.new_temp();
            let payload = self.new_temp();
            self.out.push_str(&format!(
                "  {tag_ptr} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 0\n  {tag} = load i32, ptr {tag_ptr}\n  {payload} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 2\n"
            ));
            let done = self.new_label();
            let mut cases = Vec::new();
            let mut bodies = Vec::new();
            for (index, variant) in plan.enum_variants.iter().enumerate() {
                if variant.is_empty() {
                    continue;
                }
                let label = self.new_label();
                cases.push(format!("    i32 {index}, label %{label}\n"));
                bodies.push((label, variant.clone()));
            }
            self.out.push_str(&format!(
                "  switch i32 {tag}, label %{done} [\n{}  ]\n",
                cases.join("")
            ));
            for (label, variant) in bodies {
                self.out.push_str(&format!("{label}:\n"));
                for (offset, field_ty) in variant {
                    let field_slot = self.new_temp();
                    self.out.push_str(&format!(
                        "  {field_slot} = getelementptr inbounds i8, ptr {payload}, i64 {offset}\n"
                    ));
                    self.emit_drop_plan(&field_slot, &field_ty, flags, mask_value, bit)?;
                }
                self.out.push_str(&format!("  br label %{done}\n"));
            }
            self.out.push_str(&format!("{done}:\n"));
        }
        Ok(())
    }

    fn emit_async_result(&mut self, function: &IrFunction, base: &str) -> Result<(), CodegenError> {
        let state_ty = format!("%async.{base}");
        let ret = self.llvm_ty(&function.ret)?;
        let index = 1 + function.locals.len();
        let (_, result_bit) = self.async_drop_layout(function)?;
        let debug = self.debug_helper_metadata(
            function,
            "result",
            &[Ty::Ptr {
                mutable: true,
                inner: Box::new(Ty::Unit),
            }],
            &function.ret,
        )?;
        let dbg = debug
            .as_ref()
            .map(|(subprogram, _, _)| format!(" !dbg !{subprogram}"))
            .unwrap_or_default();
        let start = self.out.len();
        self.out.push_str(&format!(
            "define {ret} @{base}_result(ptr %task){dbg} {{\nentry:\n"
        ));
        self.emit_async_task_debug(base, function, debug.as_ref())?;
        self.out.push_str(&format!(
            "  %resultp = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {index}\n  %value = load {ret}, ptr %resultp\n"
        ));
        if let Some(bit) = result_bit {
            let flags_index = self.async_flags_index(function);
            let flags = self.new_temp();
            self.out.push_str(&format!(
                "  {flags} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {flags_index}\n"
            ));
            self.async_set_flag(&flags, bit, false);
        }
        self.out.push_str(&format!("  ret {ret} %value\n}}\n\n"));
        if let Some((_, entry, body)) = debug {
            self.attach_debug_to_calls(start, start, Some(entry), Some(body));
        }
        Ok(())
    }

    fn emit_async_poll(
        &mut self,
        function: &IrFunction,
        base: &str,
        state_ty: &str,
    ) -> Result<(), CodegenError> {
        let sites = count_async_awaits(&function.body);
        let flags_index =
            1 + function.locals.len() + usize::from(!matches!(function.ret, Ty::Unit | Ty::Never));
        let flags_words = self.async_flags_words(function)?;
        let child_base = flags_index + flags_words;
        let done_tag = sites + 1;
        let mut poll_labels = Vec::new();
        let mut resume_labels = Vec::new();
        let mut pending_labels = Vec::new();
        for _ in 0..sites {
            poll_labels.push(self.new_label());
            resume_labels.push(self.new_label());
            pending_labels.push(self.new_label());
        }

        let debug = self.debug_helper_metadata(
            function,
            "poll",
            &[Ty::Ptr {
                mutable: true,
                inner: Box::new(Ty::Unit),
            }],
            &Ty::I32,
        )?;
        let dbg = debug
            .as_ref()
            .map(|(subprogram, _, _)| format!(" !dbg !{subprogram}"))
            .unwrap_or_default();
        let debug_subprogram = debug.as_ref().map(|(subprogram, _, _)| *subprogram);
        self.begin_debug_lines(&function.name, true, debug_subprogram);
        let start = self.out.len();
        self.out.push_str(&format!(
            "define i32 @{base}_poll(ptr %task){dbg} {{\nentry:\n"
        ));
        self.emit_async_task_debug(base, function, debug.as_ref())?;
        let body_start = self.out.len();
        let state_field = self.new_temp();
        self.out.push_str(&format!(
            "  {state_field} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 0\n  %state = load i32, ptr {state_field}\n"
        ));
        self.locals.clear();
        self.break_targets.clear();
        self.terminated = false;
        self.current_ret = Some(function.ret.clone());
        for local in &function.locals {
            let llvm_ty = self.llvm_ty(&local.ty)?;
            let pointer = self.new_temp();
            let field = 1 + local.id.0 as usize;
            self.out.push_str(&format!(
                "  {pointer} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n"
            ));
            let _ = llvm_ty;
            self.locals.insert(local.id, (pointer, local.ty.clone()));
        }
        let mut child_ptrs = Vec::with_capacity(sites);
        for index in 0..sites {
            let pointer = self.new_temp();
            let field = child_base + index;
            self.out.push_str(&format!(
                "  {pointer} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n"
            ));
            child_ptrs.push(pointer);
        }
        let scope_base = child_base + sites;
        let scope_count = count_async_scopes(&function.body);
        let mut scope_slots = Vec::with_capacity(scope_count);
        for index in 0..scope_count {
            let pointer = self.new_temp();
            let field = scope_base + index;
            self.out.push_str(&format!(
                "  {pointer} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n"
            ));
            scope_slots.push(pointer);
        }
        let slot_base = scope_base + scope_count;
        let slot_kinds = async_slots(&function.body);
        let mut slots = Vec::with_capacity(slot_kinds.len());
        for (index, kind) in slot_kinds.into_iter().enumerate() {
            let pointer = self.new_temp();
            let field = slot_base + index;
            self.out.push_str(&format!(
                "  {pointer} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {field}\n"
            ));
            slots.push((pointer, kind));
        }
        let result_ptr = if matches!(function.ret, Ty::Unit | Ty::Never) {
            None
        } else {
            let pointer = self.new_temp();
            let index = 1 + function.locals.len();
            self.out.push_str(&format!(
                "  {pointer} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {index}\n"
            ));
            Some(pointer)
        };

        let flags = self.new_temp();
        self.out.push_str(&format!(
            "  {flags} = getelementptr inbounds {state_ty}, ptr %task, i32 0, i32 {flags_index}\n"
        ));
        let (drop_bits, result_bit) = self.async_drop_layout(function)?;
        let catch_ids = async_catches(&function.body);
        let catch_plans: Vec<AsyncCatchPlan> = catch_ids
            .iter()
            .map(|info| AsyncCatchPlan {
                state: info.state,
                handler: self.new_label(),
                resumable: info.resumable,
            })
            .collect();
        if !catch_plans.is_empty() {
            self.out.push_str("  br label %catch_check_0\n");
            for (index, plan) in catch_plans.iter().enumerate() {
                let next = if index + 1 < catch_plans.len() {
                    format!("catch_check_{}", index + 1)
                } else {
                    "catch_dispatch".to_string()
                };
                let state_slot = self
                    .locals
                    .get(&plan.state)
                    .map(|(slot, _)| slot.clone())
                    .ok_or_else(|| CodegenError::Unsupported("missing catch state slot".into()))?;
                let phase = self.new_temp();
                let is_body = self.new_temp();
                let buffer = self.new_temp();
                let status = self.new_temp();
                let panicked = self.new_temp();
                self.out.push_str(&format!(
                    "catch_check_{index}:\n  {phase} = load i32, ptr {state_slot}\n  {is_body} = icmp eq i32 {phase}, 1\n  br i1 {is_body}, label %catch_body_{index}, label %{next}\ncatch_body_{index}:\n  {buffer} = alloca [512 x i8], align 16\n  {status} = call i32 @setjmp(ptr {buffer})\n  {panicked} = icmp ne i32 {status}, 0\n  br i1 {panicked}, label %{}, label %catch_push_{index}\ncatch_push_{index}:\n  call void @saq_panic_push_frame(ptr {buffer})\n  br label %{next}\n",
                    plan.handler
                ));
            }
            self.out.push_str("catch_dispatch:\n");
        }

        if sites == 0 {
            self.out.push_str("  br label %start\nstart:\n");
        } else {
            let mut cases = String::new();
            for site in 1..=sites {
                let label = if is_yield_await(function, site) {
                    &resume_labels[site - 1]
                } else {
                    &poll_labels[site - 1]
                };
                cases.push_str(&format!("    i32 {site}, label %{label}\n"));
            }
            cases.push_str(&format!("    i32 {done_tag}, label %done\n"));
            self.out.push_str(&format!(
                "  switch i32 %state, label %start [\n{cases}  ]\nstart:\n"
            ));
        }

        self.active_contract = if function.ensures.is_empty() {
            None
        } else {
            Some(ActiveContract {
                function: function.name.clone(),
                ensures: function.ensures.clone(),
                result: function.contract_result,
            })
        };
        if !function.requires.is_empty() {
            self.emit_contract_assertions(&function.requires, "requires", &function.name)?;
        }
        let mut ctx = AsyncCtx {
            state_field,
            flags,
            drop_bits,
            result_bit,
            result_ptr,
            done_tag,
            child_ptrs,
            scope_slots,
            slots,
            catch_plans,
            next_catch: 0,
            poll_labels,
            resume_labels,
            pending_labels,
            next_site: 0,
            next_scope_slot: 0,
            next_slot: 0,
        };
        let saved_flags = self.active_drop_flags.take();
        let saved_bits = std::mem::take(&mut self.active_drop_bits);
        self.active_drop_flags = Some(ctx.flags.clone());
        self.active_drop_bits = ctx.drop_bits.clone();
        let body_result = self.emit_async_body(function, &mut ctx);
        self.active_drop_flags = saved_flags;
        self.active_drop_bits = saved_bits;
        body_result?;
        if !self.terminated {
            self.finish_async_poll(&ctx);
        }
        self.active_contract = None;
        self.out.push_str("done:\n  ret i32 1\n}\n\n");
        if let Some((_, entry, body)) = debug {
            self.attach_debug_to_calls(start, body_start, Some(entry), Some(body));
        }
        Ok(())
    }

    fn finish_async_poll(&mut self, ctx: &AsyncCtx) {
        self.out.push_str(&format!(
            "  store i32 {}, ptr {}\n{}  ret i32 1\n",
            ctx.done_tag,
            ctx.state_field,
            self.async_catch_pop_code()
        ));
        self.terminated = true;
    }

    fn emit_async_body(
        &mut self,
        function: &IrFunction,
        ctx: &mut AsyncCtx,
    ) -> Result<(), CodegenError> {
        let value = self.emit_async_block_value(&function.body, ctx)?;
        if !self.terminated {
            self.emit_contract_result_store(value.as_ref())?;
            self.emit_active_ensures()?;
            if let (Some(result_ptr), Some(value)) = (&ctx.result_ptr, value) {
                let llvm_ty = self.llvm_ty(&value.ty)?;
                self.out.push_str(&format!(
                    "  store {llvm_ty} {}, ptr {result_ptr}\n",
                    value.operand
                ));
                if let Some(bit) = ctx.result_bit {
                    self.async_set_flag(&ctx.flags, bit, true);
                }
            }
            self.finish_async_poll(ctx);
        }
        Ok(())
    }

    fn emit_async_expr_value(
        &mut self,
        expr: &IrExpr,
        ctx: &mut AsyncCtx,
    ) -> Result<Value, CodegenError> {
        match &expr.kind {
            IrExprKind::Await { expr: inner } => Ok(self
                .emit_async_await(inner, ctx)?
                .unwrap_or_else(Value::unit)),
            IrExprKind::Builtin { name, args } if name == "timer_sleep_ms" => {
                self.emit_async_timer_sleep_ms(args, ctx)?;
                Ok(Value::unit())
            }
            IrExprKind::Scope { block } => self.emit_async_scope(block, ctx),
            IrExprKind::Block(block) => Ok(self
                .emit_async_block_value(block, ctx)?
                .unwrap_or_else(Value::unit)),
            IrExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.emit_async_if(cond, then_block, else_branch.as_deref(), &expr.ty, ctx),
            IrExprKind::Try {
                expr: inner,
                converter,
            } => self.emit_async_try(inner, &expr.ty, converter.as_ref(), ctx),
            IrExprKind::Match { scrutinee, arms } => {
                self.emit_async_match(scrutinee, arms, &expr.ty, ctx)
            }
            IrExprKind::Catch {
                body,
                param,
                state,
                result,
                handler,
                resume_state,
                ..
            } => self.emit_async_catch(
                body,
                *param,
                *state,
                *result,
                handler,
                &expr.ty,
                *resume_state,
                ctx,
            ),
            _ => self.gen_expr(expr),
        }
    }

    fn async_catch_pop_code(&self) -> String {
        self.catch_pop_code(self.total_catch_depth())
    }

    fn total_catch_depth(&self) -> usize {
        self.sync_catch_depth + self.async_catch_depth
    }

    fn catch_pop_code(&self, frames: usize) -> String {
        "  call void @saq_panic_pop_frame()\n".repeat(frames)
    }

    fn loop_catch_pop_code(&self) -> String {
        let target = self.loop_catch_depths.last().copied().unwrap_or(0);
        self.catch_pop_code(self.total_catch_depth().saturating_sub(target))
    }

    fn emit_async_timer_sleep_ms(
        &mut self,
        args: &[IrExpr],
        ctx: &mut AsyncCtx,
    ) -> Result<(), CodegenError> {
        let site = ctx.next_site + 1;
        ctx.next_site += 1;
        let resume = ctx.resume_labels[site - 1].clone();
        let parked_label = self.new_label();
        let millis = args
            .first()
            .ok_or_else(|| CodegenError::Unsupported("missing sleep duration".into()))?;
        let millis = self.gen_expr(millis)?;
        let nanos = self.new_temp();
        self.out
            .push_str(&format!("  {nanos} = sext i32 {} to i64\n", millis.operand));
        let delay = self.new_temp();
        self.out
            .push_str(&format!("  {delay} = mul i64 {nanos}, 1000000\n"));
        let timer = self.new_temp();
        self.out.push_str(&format!(
            "  {timer} = call i64 @saq_timer_after_ns(i64 {delay})\n"
        ));
        let child_slot = ctx.child_ptrs[site - 1].clone();
        let timer_ptr = self.new_temp();
        self.out.push_str(&format!(
                "  {timer_ptr} = inttoptr i64 {timer} to ptr\n  store ptr {timer_ptr}, ptr {child_slot}\n"
            ));
        let parked = self.new_temp();
        self.out.push_str(&format!(
            "  {parked} = call i32 @saq_task_park_timer(i64 {timer})\n"
        ));
        let did_park = self.new_temp();
        self.out.push_str(&format!(
                "  {did_park} = icmp eq i32 {parked}, 1\n  br i1 {did_park}, label %{parked_label}, label %{resume}\n{parked_label}:\n  store i32 {site}, ptr {}\n{}  ret i32 2\n{resume}:\n",
                ctx.state_field,
                self.async_catch_pop_code()
            ));
        let loaded_ptr = self.new_temp();
        let loaded_timer = self.new_temp();
        self.out.push_str(&format!(
                "  {loaded_ptr} = load ptr, ptr {child_slot}\n  {loaded_timer} = ptrtoint ptr {loaded_ptr} to i64\n  call void @saq_timer_free(i64 {loaded_timer})\n"
            ));
        self.terminated = false;
        Ok(())
    }

    fn emit_async_try(
        &mut self,
        inner: &IrExpr,
        result_ty: &Ty,
        converter: Option<&(String, String)>,
        ctx: &mut AsyncCtx,
    ) -> Result<Value, CodegenError> {
        let value = self.emit_async_expr_value(inner, ctx)?;
        let Some((enum_name, enum_args)) = enum_parts(&value.ty) else {
            return Err(CodegenError::Unsupported(
                "`?` on a non-enum expression".into(),
            ));
        };
        let info = self
            .program
            .enums
            .get(&enum_name)
            .ok_or_else(|| CodegenError::Unsupported("unknown enum".into()))?;
        let variants = if info.generic_params.is_empty() {
            info.variants.clone()
        } else {
            instantiate_enum_variants(info, &enum_args)?
        };
        let success = if variants.iter().any(|variant| variant.name == "Ok") {
            "Ok"
        } else if variants.iter().any(|variant| variant.name == "Some") {
            "Some"
        } else {
            return Err(CodegenError::Unsupported(
                "`?` requires an `Ok` or `Some` variant".into(),
            ));
        };
        let ok_index = variants
            .iter()
            .position(|variant| variant.name == success)
            .ok_or_else(|| CodegenError::Unsupported("`?` success variant missing".into()))?;
        let ok_ty = variants
            .get(ok_index)
            .and_then(|variant| variant.fields.first())
            .cloned()
            .unwrap_or(Ty::Unit);
        if variants
            .iter()
            .all(|variant| variant.name != "Err" && variant.name != "None")
        {
            return Err(CodegenError::Unsupported(
                "`?` requires an `Err` or `None` variant".into(),
            ));
        }
        let expected_ret = self
            .current_ret
            .clone()
            .ok_or_else(|| CodegenError::Unsupported("`?` outside a function".into()))?;
        if expected_ret != value.ty && converter.is_none() {
            return Err(CodegenError::Unsupported(
                "`?` return type does not match the function".into(),
            ));
        }
        let inner_layouts = enum_payload_layout(self.program, &enum_name, &enum_args)?.2;
        let enum_ty = self.llvm_ty(&value.ty)?;
        let slot = self.new_temp();
        self.out.push_str(&format!(
            "  {slot} = alloca {enum_ty}\n  store {enum_ty} {}, ptr {slot}\n",
            value.operand
        ));
        let tag_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {tag_ptr} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 0\n"
        ));
        let tag = self.new_temp();
        self.out
            .push_str(&format!("  {tag} = load i32, ptr {tag_ptr}\n"));
        let ok_label = self.new_label();
        let err_label = self.new_label();
        let merge_label = self.new_label();
        let result_llvm = self.llvm_ty(result_ty)?;
        let result_slot = self.new_temp();
        self.out
            .push_str(&format!("  {result_slot} = alloca {result_llvm}\n"));
        let is_ok = self.new_temp();
        self.out
            .push_str(&format!("  {is_ok} = icmp eq i32 {tag}, {ok_index}\n"));
        self.out.push_str(&format!(
            "  br i1 {is_ok}, label %{ok_label}, label %{err_label}\n"
        ));
        self.out.push_str(&format!("{ok_label}:\n"));
        self.terminated = false;
        let offset = inner_layouts
            .get(ok_index)
            .and_then(|layout| layout.first())
            .map(|(_, offset)| *offset)
            .unwrap_or(0);
        let payload_base = self.new_temp();
        self.out.push_str(&format!(
            "  {payload_base} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 2\n"
        ));
        let payload_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {payload_ptr} = getelementptr inbounds i8, ptr {payload_base}, i64 {offset}\n"
        ));
        let ok_llvm = self.llvm_ty(&ok_ty)?;
        let converted = self.new_temp();
        self.out.push_str(&format!(
            "  {converted} = load {ok_llvm}, ptr {payload_ptr}, align 1\n  store {result_llvm} {converted}, ptr {result_slot}\n  br label %{merge_label}\n"
        ));

        self.out.push_str(&format!("{err_label}:\n"));
        let outer_value = if let Some((module, name)) = converter {
            let err_index = variants
                .iter()
                .position(|variant| variant.name == "Err")
                .ok_or_else(|| CodegenError::Unsupported("`?` requires an `Err` variant".into()))?;
            let inner_err_ty = variants
                .get(err_index)
                .and_then(|variant| variant.fields.first())
                .cloned()
                .ok_or_else(|| CodegenError::Unsupported("`?` Err payload missing".into()))?;
            let inner_err_llvm = self.llvm_ty(&inner_err_ty)?;
            let inner_offset = inner_layouts
                .get(err_index)
                .and_then(|layout| layout.first())
                .map(|(_, offset)| *offset)
                .unwrap_or(0);
            let inner_payload_base = self.new_temp();
            self.out.push_str(&format!(
                "  {inner_payload_base} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 2\n"
            ));
            let inner_payload_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {inner_payload_ptr} = getelementptr inbounds i8, ptr {inner_payload_base}, i64 {inner_offset}\n"
            ));
            let inner_error = self.new_temp();
            self.out.push_str(&format!(
                "  {inner_error} = load {inner_err_llvm}, ptr {inner_payload_ptr}, align 1\n"
            ));
            let (outer_name, outer_args) = enum_parts(&expected_ret).ok_or_else(|| {
                CodegenError::Unsupported("`?` converted return type must be an enum".into())
            })?;
            let outer_info = self
                .program
                .enums
                .get(&outer_name)
                .ok_or_else(|| CodegenError::Unsupported("unknown converted enum".into()))?;
            let outer_variants = if outer_info.generic_params.is_empty() {
                outer_info.variants.clone()
            } else {
                instantiate_enum_variants(outer_info, &outer_args)?
            };
            let outer_err_index = outer_variants
                .iter()
                .position(|variant| variant.name == "Err")
                .ok_or_else(|| CodegenError::Unsupported("converted enum needs Err".into()))?;
            let outer_err_ty = outer_variants
                .get(outer_err_index)
                .and_then(|variant| variant.fields.first())
                .cloned()
                .ok_or_else(|| CodegenError::Unsupported("converted Err payload missing".into()))?;
            let outer_err_llvm = self.llvm_ty(&outer_err_ty)?;
            let converter_symbol = symbol(module, name);
            let converted_err = self.new_temp();
            self.out.push_str(&format!(
                "  {converted_err} = call {outer_err_llvm} @{converter_symbol}({inner_err_llvm} {inner_error})\n"
            ));
            let outer_enum_ty = self.llvm_ty(&expected_ret)?;
            let (_, _, outer_layouts) =
                enum_payload_layout(self.program, &outer_name, &outer_args)?;
            let outer_offset = outer_layouts
                .get(outer_err_index)
                .and_then(|layout| layout.first())
                .map(|(_, offset)| *offset)
                .unwrap_or(0);
            let outer_slot = self.new_temp();
            self.out
                .push_str(&format!("  {outer_slot} = alloca {outer_enum_ty}\n"));
            let outer_tag_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_tag_ptr} = getelementptr inbounds {outer_enum_ty}, ptr {outer_slot}, i32 0, i32 0\n  store i32 {outer_err_index}, ptr {outer_tag_ptr}\n"
            ));
            let outer_payload_base = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_payload_base} = getelementptr inbounds {outer_enum_ty}, ptr {outer_slot}, i32 0, i32 2\n"
            ));
            let outer_payload_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_payload_ptr} = getelementptr inbounds i8, ptr {outer_payload_base}, i64 {outer_offset}\n  store {outer_err_llvm} {converted_err}, ptr {outer_payload_ptr}, align 1\n"
            ));
            let outer_value = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_value} = load {outer_enum_ty}, ptr {outer_slot}\n"
            ));
            Value {
                operand: outer_value,
                ty: expected_ret.clone(),
            }
        } else {
            let err_value = self.new_temp();
            self.out
                .push_str(&format!("  {err_value} = load {enum_ty}, ptr {slot}\n"));
            Value {
                operand: err_value,
                ty: value.ty.clone(),
            }
        };
        let result_ptr = ctx
            .result_ptr
            .clone()
            .ok_or_else(|| CodegenError::Unsupported("async `?` without a result slot".into()))?;
        let expected_llvm = self.llvm_ty(&expected_ret)?;
        self.out.push_str(&format!(
            "  store {expected_llvm} {}, ptr {result_ptr}\n",
            outer_value.operand
        ));
        if let Some(bit) = ctx.result_bit {
            self.async_set_flag(&ctx.flags, bit, true);
        }
        self.finish_async_poll(ctx);

        self.out.push_str(&format!("{merge_label}:\n"));
        self.terminated = false;
        let result = self.new_temp();
        self.out.push_str(&format!(
            "  {result} = load {result_llvm}, ptr {result_slot}\n"
        ));
        Ok(Value {
            operand: result,
            ty: result_ty.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_async_catch(
        &mut self,
        body: &IrBlock,
        param: LocalId,
        state: LocalId,
        result: LocalId,
        handler: &IrBlock,
        result_ty: &Ty,
        resume_state: Option<LocalId>,
        ctx: &mut AsyncCtx,
    ) -> Result<Value, CodegenError> {
        let index = ctx.next_catch;
        ctx.next_catch += 1;
        let plan = ctx
            .catch_plans
            .get(index)
            .cloned()
            .ok_or_else(|| CodegenError::Unsupported("missing async catch plan".into()))?;
        if plan.resumable {
            return self.emit_async_resumable_catch(
                body,
                param,
                state,
                result,
                handler,
                result_ty,
                resume_state,
                ctx,
                index,
                &plan,
            );
        }
        let state_slot = self
            .locals
            .get(&state)
            .map(|(slot, _)| slot.clone())
            .ok_or_else(|| CodegenError::Unsupported("missing catch state local".into()))?;
        let result_slot = self
            .locals
            .get(&result)
            .map(|(slot, _)| slot.clone())
            .ok_or_else(|| CodegenError::Unsupported("missing catch result local".into()))?;
        let param_slot = self
            .locals
            .get(&param)
            .map(|(slot, _)| slot.clone())
            .ok_or_else(|| CodegenError::Unsupported("missing catch message local".into()))?;
        let result_llvm = if *result_ty == Ty::Unit {
            None
        } else {
            Some(self.llvm_ty(result_ty)?)
        };
        let buffer = self.new_temp();
        let status = self.new_temp();
        let panicked = self.new_temp();
        let body_label = self.new_label();
        self.out.push_str(&format!(
            "  store i32 1, ptr {state_slot}\n  {buffer} = alloca [512 x i8], align 16\n  {status} = call i32 @setjmp(ptr {buffer})\n  {panicked} = icmp ne i32 {status}, 0\n  br i1 {panicked}, label %{}, label %{body_label}\n{body_label}:\n  call void @saq_panic_push_frame(ptr {buffer})\n",
            plan.handler
        ));
        self.terminated = false;
        self.async_catch_depth += 1;
        let body_value = self.emit_async_block_value(body, ctx)?;
        self.async_catch_depth -= 1;
        if !self.terminated {
            self.out.push_str("  call void @saq_panic_pop_frame()\n");
            if let Some(llvm_ty) = &result_llvm {
                let value = body_value.ok_or_else(|| {
                    CodegenError::Unsupported("async catch body produced no value".into())
                })?;
                self.out.push_str(&format!(
                    "  store {llvm_ty} {}, ptr {result_slot}\n",
                    value.operand
                ));
            }
            self.out.push_str(&format!(
                "  store i32 3, ptr {state_slot}\n  br label %merge_{index}\n"
            ));
        }
        self.out.push_str(&format!(
            "{}:\n  call void @saq_panic_pop_frame()\n  store i32 2, ptr {state_slot}\n",
            plan.handler
        ));
        let message = self.new_temp();
        self.out.push_str(&format!(
            "  {message} = call ptr @saq_panic_message()\n  store ptr {message}, ptr {param_slot}\n"
        ));
        self.terminated = false;
        let handler_value = self.emit_async_block_value(handler, ctx)?;
        if !self.terminated {
            if let Some(llvm_ty) = &result_llvm {
                let value = handler_value.ok_or_else(|| {
                    CodegenError::Unsupported("async catch handler produced no value".into())
                })?;
                self.out.push_str(&format!(
                    "  store {llvm_ty} {}, ptr {result_slot}\n",
                    value.operand
                ));
            }
            self.out.push_str(&format!(
                "  store i32 3, ptr {state_slot}\n  br label %merge_{index}\n"
            ));
        }
        self.out.push_str(&format!("merge_{index}:\n"));
        self.terminated = false;
        if let Some(llvm_ty) = result_llvm {
            let value = self.new_temp();
            self.out
                .push_str(&format!("  {value} = load {llvm_ty}, ptr {result_slot}\n"));
            Ok(Value {
                operand: value,
                ty: result_ty.clone(),
            })
        } else {
            Ok(Value::unit())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_async_resumable_catch(
        &mut self,
        body: &IrBlock,
        param: LocalId,
        state: LocalId,
        _result: LocalId,
        handler: &IrBlock,
        _result_ty: &Ty,
        resume_state: Option<LocalId>,
        ctx: &mut AsyncCtx,
        index: usize,
        plan: &AsyncCatchPlan,
    ) -> Result<Value, CodegenError> {
        let resume_slot = resume_state
            .and_then(|local| self.locals.get(&local).map(|(slot, _)| slot.clone()))
            .ok_or_else(|| CodegenError::Unsupported("missing catch resume state local".into()))?;
        let state_slot = self
            .locals
            .get(&state)
            .map(|(slot, _)| slot.clone())
            .ok_or_else(|| CodegenError::Unsupported("missing catch state local".into()))?;
        let param_slot = self
            .locals
            .get(&param)
            .map(|(slot, _)| slot.clone())
            .ok_or_else(|| CodegenError::Unsupported("missing catch message local".into()))?;
        let count = body.stmts.len();
        let stmt_labels: Vec<String> = body.stmts.iter().map(|_| self.new_label()).collect();
        let tail_label = body.tail.as_ref().map(|_| self.new_label());
        let body_entry = self.new_label();
        let dispatch = self.new_label();
        let done = self.new_label();
        let resume_reentry = self.new_label();
        let merge = format!("merge_{index}");
        let buffer = self.new_temp();
        let status = self.new_temp();
        let panicked = self.new_temp();
        self.out.push_str(&format!(
            "  store i32 1, ptr {state_slot}\n  store i32 100, ptr {resume_slot}\n  {buffer} = alloca [512 x i8], align 16\n  {status} = call i32 @setjmp(ptr {buffer})\n  {panicked} = icmp ne i32 {status}, 0\n  br i1 {panicked}, label %{}, label %{body_entry}\n{body_entry}:\n  call void @saq_panic_push_frame(ptr {buffer})\n  br label %{dispatch}\n",
            plan.handler
        ));
        let phase = self.new_temp();
        self.out.push_str(&format!(
            "{dispatch}:\n  {phase} = load i32, ptr {resume_slot}\n  switch i32 {phase}, label %{done} [\n"
        ));
        for (offset, label) in stmt_labels.iter().enumerate() {
            self.out
                .push_str(&format!("    i32 {}, label %{label}\n", 100 + offset));
        }
        if let Some(tail_label) = &tail_label {
            self.out
                .push_str(&format!("    i32 {}, label %{tail_label}\n", 100 + count));
        }
        self.out.push_str("  ]\n");

        self.async_catch_depth += 1;
        for (offset, stmt) in body.stmts.iter().enumerate() {
            self.out.push_str(&format!(
                "{}:\n  store i32 {}, ptr {resume_slot}\n",
                stmt_labels[offset],
                101 + offset
            ));
            self.terminated = false;
            self.emit_async_stmt(stmt, ctx)?;
            if !self.terminated {
                self.out.push_str(&format!("  br label %{dispatch}\n"));
            }
        }
        if let (Some(tail), Some(tail_label)) = (&body.tail, &tail_label) {
            self.out.push_str(&format!(
                "{tail_label}:\n  store i32 3, ptr {state_slot}\n  store i32 {}, ptr {resume_slot}\n",
                101 + count
            ));
            self.terminated = false;
            let _ = self.emit_async_expr_value(tail, ctx)?;
            if !self.terminated {
                self.out.push_str(&format!("  br label %{done}\n"));
            }
        }
        self.async_catch_depth -= 1;

        self.out.push_str(&format!(
            "{done}:\n  call void @saq_panic_pop_frame()\n  store i32 3, ptr {state_slot}\n  br label %{merge}\n"
        ));
        self.out.push_str(&format!(
            "{}:\n  call void @saq_panic_pop_frame()\n  store i32 2, ptr {state_slot}\n",
            plan.handler
        ));
        let message = self.new_temp();
        self.out.push_str(&format!(
            "  {message} = call ptr @saq_panic_message()\n  store ptr {message}, ptr {param_slot}\n"
        ));
        self.terminated = false;
        let saved_target = self.catch_resume_target.clone();
        self.catch_resume_target = Some(resume_reentry.clone());
        let _ = self.emit_async_block_value(handler, ctx)?;
        self.catch_resume_target = saved_target;
        if !self.terminated {
            self.out.push_str(&format!(
                "  store i32 3, ptr {state_slot}\n  br label %{merge}\n"
            ));
        }
        let reentry_buffer = self.new_temp();
        let reentry_status = self.new_temp();
        let reentry_panicked = self.new_temp();
        let reentry_push = self.new_label();
        self.out.push_str(&format!(
            "{resume_reentry}:\n  store i32 1, ptr {state_slot}\n  {reentry_buffer} = alloca [512 x i8], align 16\n  {reentry_status} = call i32 @setjmp(ptr {reentry_buffer})\n  {reentry_panicked} = icmp ne i32 {reentry_status}, 0\n  br i1 {reentry_panicked}, label %{}, label %{reentry_push}\n{reentry_push}:\n  call void @saq_panic_push_frame(ptr {reentry_buffer})\n  br label %{dispatch}\n",
            plan.handler
        ));
        self.out.push_str(&format!("{merge}:\n"));
        self.terminated = false;
        Ok(Value::unit())
    }

    fn emit_async_scope(
        &mut self,
        block: &IrBlock,
        ctx: &mut AsyncCtx,
    ) -> Result<Value, CodegenError> {
        let index = ctx.next_scope_slot;
        ctx.next_scope_slot += 1;
        let slot = ctx
            .scope_slots
            .get(index)
            .cloned()
            .ok_or_else(|| CodegenError::Unsupported("missing async scope slot".into()))?;
        let handle = self.new_temp();
        self.out.push_str(&format!(
            "  {handle} = call ptr @saq_scope_begin()\n  store ptr {handle}, ptr {slot}\n"
        ));
        self.scope_stack.push(ScopeRef {
            handle: handle.clone(),
            state_slot: Some(slot.clone()),
        });
        let value = self.emit_async_block_value(block, ctx)?;
        self.scope_stack.pop();
        if !self.terminated {
            let loaded = self.new_temp();
            self.out.push_str(&format!(
                "  {loaded} = load ptr, ptr {slot}\n  call void @saq_scope_end(ptr {loaded})\n"
            ));
        }
        Ok(value.unwrap_or_else(Value::unit))
    }

    fn emit_async_stmt(&mut self, stmt: &IrStmt, ctx: &mut AsyncCtx) -> Result<(), CodegenError> {
        match stmt {
            IrStmt::Let { local, init, .. } => {
                if let Some(init) = init {
                    let value = self.emit_async_expr_value(init, ctx)?;
                    if value.ty != Ty::Unit {
                        if let Some((slot, ty)) = self.locals.get(local).cloned() {
                            let llvm_ty = self.llvm_ty(&ty)?;
                            self.out.push_str(&format!(
                                "  store {llvm_ty} {}, ptr {slot}\n",
                                value.operand
                            ));
                            if let Some(bit) = ctx.drop_bits.get(local).copied() {
                                self.async_set_flag(&ctx.flags, bit, true);
                            }
                        }
                    }
                }
            }
            IrStmt::Expr(expr) => {
                if let IrExprKind::Assign { target, value } = &expr.kind {
                    if let IrExprKind::Local(id) = &target.kind {
                        let same_local =
                            matches!(&value.kind, IrExprKind::Local(source) if source == id);
                        if !same_local {
                            if let (Some(bit), Some((slot, ty))) =
                                (ctx.drop_bits.get(id).copied(), self.locals.get(id).cloned())
                            {
                                let mask = self.load_flag_word(&ctx.flags, bit);
                                self.emit_drop_plan(&slot, &ty, &ctx.flags, &mask, bit)?;
                            }
                        }
                    }
                }
                self.emit_async_expr_value(expr, ctx)?;
                if let IrExprKind::Assign { target, .. } = &expr.kind {
                    if let IrExprKind::Local(id) = &target.kind {
                        if let Some(bit) = ctx.drop_bits.get(id).copied() {
                            self.async_set_flag(&ctx.flags, bit, true);
                        }
                    }
                }
            }
            IrStmt::While { cond, body, .. } => {
                self.emit_async_while(cond, body, ctx)?;
            }
            IrStmt::Loop { body } => self.emit_async_loop(body, ctx)?,
            IrStmt::For {
                local, iter, body, ..
            } => self.emit_async_for(*local, iter, body, ctx)?,
            IrStmt::Return(value) => {
                let value = match value {
                    Some(value) => Some(self.emit_async_expr_value(value, ctx)?),
                    None => None,
                };
                self.emit_contract_result_store(value.as_ref())?;
                self.emit_active_ensures()?;
                if let (Some(result_ptr), Some(value)) = (&ctx.result_ptr, value) {
                    let llvm_ty = self.llvm_ty(&value.ty)?;
                    self.out.push_str(&format!(
                        "  store {llvm_ty} {}, ptr {result_ptr}\n",
                        value.operand
                    ));
                    if let Some(bit) = ctx.result_bit {
                        self.async_set_flag(&ctx.flags, bit, true);
                    }
                }
                self.close_process_scopes();
                self.emit_effect_pops(self.effect_depth);
                self.effect_depth = 0;
                self.finish_async_poll(ctx);
            }
            IrStmt::Break => {
                if let Some((target, _)) = self.break_targets.last().cloned() {
                    self.emit_async_loop_exit_drops(ctx)?;
                    self.out.push_str(&self.loop_catch_pop_code());
                    self.emit_effect_pops_to_depth(
                        self.loop_effect_depths.last().copied().unwrap_or(0),
                    );
                    self.out.push_str(&format!("  br label %{target}\n"));
                    self.terminated = true;
                } else {
                    return Err(CodegenError::Unsupported("break outside of a loop".into()));
                }
            }
            IrStmt::Continue => {
                if let Some((_, target)) = self.break_targets.last().cloned() {
                    self.emit_async_loop_exit_drops(ctx)?;
                    self.out.push_str(&self.loop_catch_pop_code());
                    self.emit_effect_pops_to_depth(
                        self.loop_effect_depths.last().copied().unwrap_or(0),
                    );
                    self.out.push_str(&format!("  br label %{target}\n"));
                    self.terminated = true;
                } else {
                    return Err(CodegenError::Unsupported(
                        "continue outside of a loop".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    fn emit_async_scope_drops(
        &mut self,
        locals: &[LocalId],
        ctx: &AsyncCtx,
    ) -> Result<(), CodegenError> {
        for id in locals.iter().rev() {
            let Some(bit) = ctx.drop_bits.get(id).copied() else {
                continue;
            };
            let Some((slot, ty)) = self.locals.get(id).cloned() else {
                continue;
            };
            let mask = self.load_flag_word(&ctx.flags, bit);
            self.emit_drop_plan(&slot, &ty, &ctx.flags, &mask, bit)?;
            self.async_set_flag(&ctx.flags, bit, false);
        }
        Ok(())
    }

    fn emit_async_loop_exit_drops(&mut self, ctx: &AsyncCtx) -> Result<(), CodegenError> {
        let depth = self
            .async_loop_scope_depths
            .last()
            .copied()
            .unwrap_or_default();
        let locals = self
            .async_block_scopes
            .get(depth..)
            .unwrap_or_default()
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        self.emit_async_scope_drops(&locals, ctx)
    }

    fn emit_async_block_value(
        &mut self,
        block: &IrBlock,
        ctx: &mut AsyncCtx,
    ) -> Result<Option<Value>, CodegenError> {
        let mut declared = Vec::new();
        for stmt in &block.stmts {
            if let IrStmt::Let { local, .. } = stmt {
                declared.push(*local);
            }
        }
        self.async_block_scopes.push(declared.clone());
        for stmt in &block.stmts {
            if self.terminated {
                break;
            }
            let debug_start = self.out.len();
            let debug_line = self.next_async_statement_line();
            self.emit_async_stmt(stmt, ctx)?;
            self.attach_statement_debug(debug_start, debug_line);
        }
        if self.terminated {
            self.async_block_scopes.pop();
            return Ok(None);
        }
        if let Some(tail) = &block.tail {
            let value = self.emit_async_expr_value(tail, ctx)?;
            self.emit_async_scope_drops(&declared, ctx)?;
            self.async_block_scopes.pop();
            return Ok(Some(value));
        }
        self.emit_async_scope_drops(&declared, ctx)?;
        self.async_block_scopes.pop();
        Ok(None)
    }

    fn emit_async_while(
        &mut self,
        cond: &IrExpr,
        body: &IrBlock,
        ctx: &mut AsyncCtx,
    ) -> Result<(), CodegenError> {
        let cond_label = self.new_label();
        let body_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{cond_label}:\n"));
        let condition = self.gen_expr(cond)?;
        self.out.push_str(&format!(
            "  br i1 {}, label %{body_label}, label %{exit_label}\n",
            condition.operand
        ));
        self.out.push_str(&format!("{body_label}:\n"));
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), cond_label.clone()));
        self.async_loop_scope_depths
            .push(self.async_block_scopes.len());
        self.terminated = false;
        self.emit_async_block_value(body, ctx)?;
        self.async_loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out.push_str(&format!("  br label %{cond_label}\n"));
        }
        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn emit_async_loop(&mut self, body: &IrBlock, ctx: &mut AsyncCtx) -> Result<(), CodegenError> {
        let body_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{body_label}\n"));
        self.out.push_str(&format!("{body_label}:\n"));
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), body_label.clone()));
        self.async_loop_scope_depths
            .push(self.async_block_scopes.len());
        self.terminated = false;
        self.emit_async_block_value(body, ctx)?;
        self.async_loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out.push_str(&format!("  br label %{body_label}\n"));
        }
        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn emit_async_if(
        &mut self,
        cond: &IrExpr,
        then_block: &IrBlock,
        else_branch: Option<&IrExpr>,
        ty: &Ty,
        ctx: &mut AsyncCtx,
    ) -> Result<Value, CodegenError> {
        let result_slot = if matches!(ty, Ty::Unit | Ty::Never) {
            None
        } else {
            let (slot, kind) =
                ctx.slots.get(ctx.next_slot).cloned().ok_or_else(|| {
                    CodegenError::Unsupported("missing async if result slot".into())
                })?;
            ctx.next_slot += 1;
            match kind {
                AsyncSlotKind::Value(_) => Some((slot, self.llvm_ty(ty)?)),
                AsyncSlotKind::Index => {
                    return Err(CodegenError::Unsupported("invalid if result slot".into()))
                }
            }
        };
        let then_label = self.new_label();
        let else_label = self.new_label();
        let merge_label = self.new_label();
        let condition = self.gen_expr(cond)?;
        self.out.push_str(&format!(
            "  br i1 {}, label %{then_label}, label %{else_label}\n",
            condition.operand
        ));
        self.out.push_str(&format!("{then_label}:\n"));
        self.terminated = false;
        let then_value = self.emit_async_block_value(then_block, ctx)?;
        if !self.terminated {
            if let (Some((slot, llvm_ty)), Some(value)) = (&result_slot, then_value) {
                self.out.push_str(&format!(
                    "  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
            }
            self.out.push_str(&format!("  br label %{merge_label}\n"));
        }
        self.out.push_str(&format!("{else_label}:\n"));
        self.terminated = false;
        if let Some(else_branch) = else_branch {
            let else_value = self.emit_async_expr_value(else_branch, ctx)?;
            if !self.terminated {
                if let Some((slot, llvm_ty)) = &result_slot {
                    self.out.push_str(&format!(
                        "  store {llvm_ty} {}, ptr {slot}\n",
                        else_value.operand
                    ));
                }
                self.out.push_str(&format!("  br label %{merge_label}\n"));
            }
        } else {
            self.out.push_str(&format!("  br label %{merge_label}\n"));
        }
        self.out.push_str(&format!("{merge_label}:\n"));
        self.terminated = false;
        if let Some((slot, llvm_ty)) = result_slot {
            let temp = self.new_temp();
            self.out
                .push_str(&format!("  {temp} = load {llvm_ty}, ptr {slot}\n"));
            Ok(Value {
                operand: temp,
                ty: ty.clone(),
            })
        } else {
            Ok(Value::unit())
        }
    }

    fn emit_async_match(
        &mut self,
        scrutinee: &IrExpr,
        arms: &[IrArm],
        ty: &Ty,
        ctx: &mut AsyncCtx,
    ) -> Result<Value, CodegenError> {
        if arms.is_empty() {
            return Ok(Value::unit());
        }
        let (scrutinee_slot, scrutinee_kind) =
            ctx.slots.get(ctx.next_slot).cloned().ok_or_else(|| {
                CodegenError::Unsupported("missing async match place slot".into())
            })?;
        ctx.next_slot += 1;
        if !matches!(scrutinee_kind, AsyncSlotKind::Value(_)) {
            return Err(CodegenError::Unsupported(
                "invalid async match place slot".into(),
            ));
        }
        let result_slot = if matches!(ty, Ty::Unit | Ty::Never) {
            None
        } else {
            let (slot, kind) = ctx.slots.get(ctx.next_slot).cloned().ok_or_else(|| {
                CodegenError::Unsupported("missing async match result slot".into())
            })?;
            ctx.next_slot += 1;
            match kind {
                AsyncSlotKind::Value(_) => Some((slot, self.llvm_ty(ty)?)),
                AsyncSlotKind::Index => {
                    return Err(CodegenError::Unsupported(
                        "invalid match result slot".into(),
                    ))
                }
            }
        };
        let mut scrutinee_value = self.emit_async_expr_value(scrutinee, ctx)?;
        let mut borrow_bindings = false;
        if let Ty::Ref { inner, .. } = &scrutinee_value.ty {
            borrow_bindings = true;
            let loaded = self.new_temp();
            let inner_llvm = self.llvm_ty(inner)?;
            self.out.push_str(&format!(
                "  {loaded} = load {inner_llvm}, ptr {}\n",
                scrutinee_value.operand
            ));
            scrutinee_value = Value {
                operand: loaded,
                ty: (**inner).clone(),
            };
        }
        let scrutinee_ty = self.llvm_ty(&scrutinee_value.ty)?;
        self.out.push_str(&format!(
            "  store {scrutinee_ty} {}, ptr {scrutinee_slot}\n",
            scrutinee_value.operand
        ));
        let merge_label = self.new_label();
        let mut arm_labels = Vec::new();
        let mut test_labels = Vec::new();
        for _ in arms {
            arm_labels.push(self.new_label());
            test_labels.push(self.new_label());
        }
        let mut catch_all = false;
        for (index, arm) in arms.iter().enumerate() {
            if catch_all {
                break;
            }
            let next_label = test_labels
                .get(index + 1)
                .cloned()
                .unwrap_or_else(|| merge_label.clone());
            if index > 0 {
                self.out.push_str(&format!("{}:\n", test_labels[index]));
                self.terminated = false;
            }
            let mut unbound = Vec::new();
            self.emit_pattern_check(
                &arm.pattern,
                &scrutinee_slot,
                &scrutinee_value.ty,
                &arm_labels[index],
                &next_label,
                !borrow_bindings,
                &mut unbound,
                arm.guard.is_some(),
            )?;
            self.out.push_str(&format!("{}:\n", arm_labels[index]));
            self.terminated = false;
            let mut bindings = std::collections::BTreeSet::new();
            ir_declared_pattern(&arm.pattern, &mut bindings);
            let bindings = bindings.into_iter().collect::<Vec<_>>();
            self.async_block_scopes.push(bindings.clone());
            if let Some(guard) = &arm.guard {
                let guard_value = self.emit_async_expr_value(guard, ctx)?;
                let guard_body = self.new_label();
                let guard_fail = self.new_label();
                self.out.push_str(&format!(
                    "  br i1 {}, label %{guard_body}, label %{guard_fail}\n{guard_fail}:\n",
                    guard_value.operand
                ));
                self.clear_pattern_bindings(&bindings);
                self.out
                    .push_str(&format!("  br label %{next_label}\n{guard_body}:\n"));
                self.terminated = false;
            }
            for (place, ty) in &unbound {
                if self.drop_plan(ty).is_some() {
                    self.emit_drop_plan(place, ty, "null", "-1", 0)?;
                }
            }
            let value = self.emit_async_expr_value(&arm.body, ctx)?;
            if !self.terminated {
                if let Some((slot, llvm_ty)) = &result_slot {
                    self.out.push_str(&format!(
                        "  store {llvm_ty} {}, ptr {slot}\n",
                        value.operand
                    ));
                }
                self.emit_async_scope_drops(&bindings, ctx)?;
                self.out.push_str(&format!("  br label %{merge_label}\n"));
            }
            self.async_block_scopes.pop();
            catch_all = matches!(arm.pattern, IrPattern::Wildcard | IrPattern::Binding(_))
                && arm.guard.is_none();
        }
        self.out.push_str(&format!("{merge_label}:\n"));
        self.terminated = false;
        if let Some((slot, llvm_ty)) = result_slot {
            let temp = self.new_temp();
            self.out
                .push_str(&format!("  {temp} = load {llvm_ty}, ptr {slot}\n"));
            Ok(Value {
                operand: temp,
                ty: ty.clone(),
            })
        } else {
            Ok(Value::unit())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_async_for_vec(
        &mut self,
        value: Value,
        element: &Ty,
        local: LocalId,
        body: &IrBlock,
        ctx: &mut AsyncCtx,
        value_slot: &str,
        index_slot: &str,
    ) -> Result<(), CodegenError> {
        let value_ty = self.llvm_ty(&value.ty)?;
        let element_ty = self.llvm_ty(element)?;
        let (struct_ty, owned) = match &value.ty {
            Ty::Ref { inner, .. } => (self.llvm_ty(inner)?, false),
            _ => (value_ty.clone(), true),
        };
        self.out.push_str(&format!(
            "  store {value_ty} {}, ptr {value_slot}\n  store i64 0, ptr {index_slot}\n",
            value.operand
        ));
        let cond_label = self.new_label();
        let body_label = self.new_label();
        let increment_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{cond_label}:\n"));
        let struct_ptr = if owned {
            value_slot.to_string()
        } else {
            let pointer = self.new_temp();
            self.out
                .push_str(&format!("  {pointer} = load ptr, ptr {value_slot}\n"));
            pointer
        };
        let field = self.new_temp();
        self.out.push_str(&format!(
            "  {field} = getelementptr inbounds {struct_ty}, ptr {struct_ptr}, i32 0, i32 0\n"
        ));
        let handle = self.new_temp();
        self.out
            .push_str(&format!("  {handle} = load i64, ptr {field}\n"));
        let len = self.new_temp();
        self.out
            .push_str(&format!("  {len} = call i64 @saq_vec_len(i64 {handle})\n"));
        let index = self.new_temp();
        self.out
            .push_str(&format!("  {index} = load i64, ptr {index_slot}\n"));
        let condition = self.new_temp();
        self.out
            .push_str(&format!("  {condition} = icmp slt i64 {index}, {len}\n"));
        self.out.push_str(&format!(
            "  br i1 {condition}, label %{body_label}, label %{exit_label}\n"
        ));
        self.out.push_str(&format!("{body_label}:\n"));
        let item_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {item_ptr} = call ptr @saq_vec_get_ptr(i64 {handle}, i64 {index})\n"
        ));
        let item = self.new_temp();
        self.out
            .push_str(&format!("  {item} = load {element_ty}, ptr {item_ptr}\n"));
        if let Some((slot, _)) = self.locals.get(&local).cloned() {
            self.out
                .push_str(&format!("  store {element_ty} {item}, ptr {slot}\n"));
        }
        if let Some(bit) = ctx.drop_bits.get(&local).copied() {
            self.async_set_flag(&ctx.flags, bit, true);
        }
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), increment_label.clone()));
        self.async_loop_scope_depths
            .push(self.async_block_scopes.len());
        self.terminated = false;
        self.emit_async_block_value(body, ctx)?;
        self.async_loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out
                .push_str(&format!("  br label %{increment_label}\n"));
        }
        self.out.push_str(&format!("{increment_label}:\n"));
        self.terminated = false;
        let current = self.new_temp();
        self.out
            .push_str(&format!("  {current} = load i64, ptr {index_slot}\n"));
        let next = self.new_temp();
        self.out
            .push_str(&format!("  {next} = add i64 {current}, 1\n"));
        self.out
            .push_str(&format!("  store i64 {next}, ptr {index_slot}\n"));
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn emit_async_for(
        &mut self,
        local: LocalId,
        iter: &IrExpr,
        body: &IrBlock,
        ctx: &mut AsyncCtx,
    ) -> Result<(), CodegenError> {
        let value = self.emit_async_expr_value(iter, ctx)?;
        let (value_slot, value_kind) = ctx
            .slots
            .get(ctx.next_slot)
            .cloned()
            .ok_or_else(|| CodegenError::Unsupported("missing async for value slot".into()))?;
        ctx.next_slot += 1;
        if !matches!(value_kind, AsyncSlotKind::Value(_)) {
            return Err(CodegenError::Unsupported(
                "invalid async for value slot".into(),
            ));
        }
        let (index_slot, index_kind) = ctx
            .slots
            .get(ctx.next_slot)
            .cloned()
            .ok_or_else(|| CodegenError::Unsupported("missing async for index slot".into()))?;
        ctx.next_slot += 1;
        if !matches!(index_kind, AsyncSlotKind::Index) {
            return Err(CodegenError::Unsupported(
                "invalid async for index slot".into(),
            ));
        }
        if let Some(element) = vec_element_type(&value.ty) {
            return self.emit_async_for_vec(
                value,
                &element,
                local,
                body,
                ctx,
                &value_slot,
                &index_slot,
            );
        }
        let Ty::Array(element, len) = &value.ty else {
            return Err(CodegenError::Unsupported(
                "`for` over a non-array or Vec value".into(),
            ));
        };
        let array_ty = self.llvm_ty(&value.ty)?;
        let element_ty = self.llvm_ty(element.as_ref())?;
        self.out.push_str(&format!(
            "  store {array_ty} {}, ptr {value_slot}\n  store i64 0, ptr {index_slot}\n",
            value.operand
        ));
        let cond_label = self.new_label();
        let body_label = self.new_label();
        let increment_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{cond_label}:\n"));
        let index = self.new_temp();
        self.out
            .push_str(&format!("  {index} = load i64, ptr {index_slot}\n"));
        let condition = self.new_temp();
        self.out
            .push_str(&format!("  {condition} = icmp slt i64 {index}, {len}\n"));
        self.out.push_str(&format!(
            "  br i1 {condition}, label %{body_label}, label %{exit_label}\n"
        ));
        self.out.push_str(&format!("{body_label}:\n"));
        let item_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {item_ptr} = getelementptr inbounds {array_ty}, ptr {value_slot}, i64 0, i64 {index}\n"
        ));
        let item = self.new_temp();
        self.out
            .push_str(&format!("  {item} = load {element_ty}, ptr {item_ptr}\n"));
        if let Some((slot, _)) = self.locals.get(&local).cloned() {
            self.out
                .push_str(&format!("  store {element_ty} {item}, ptr {slot}\n"));
        }
        if let Some(bit) = ctx.drop_bits.get(&local).copied() {
            self.async_set_flag(&ctx.flags, bit, true);
        }
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), increment_label.clone()));
        self.async_loop_scope_depths
            .push(self.async_block_scopes.len());
        self.terminated = false;
        self.emit_async_block_value(body, ctx)?;
        self.async_loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out
                .push_str(&format!("  br label %{increment_label}\n"));
        }
        self.out.push_str(&format!("{increment_label}:\n"));
        self.terminated = false;
        let current = self.new_temp();
        self.out
            .push_str(&format!("  {current} = load i64, ptr {index_slot}\n"));
        let next = self.new_temp();
        self.out
            .push_str(&format!("  {next} = add i64 {current}, 1\n"));
        self.out
            .push_str(&format!("  store i64 {next}, ptr {index_slot}\n"));
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn emit_async_await(
        &mut self,
        inner: &IrExpr,
        ctx: &mut AsyncCtx,
    ) -> Result<Option<Value>, CodegenError> {
        let debug_start = self.out.len();
        let debug_line = if matches!(inner.ty, Ty::Task(_)) {
            None
        } else {
            self.next_await_line()
        };
        let result = self.emit_async_await_inner(inner, ctx);
        self.attach_statement_debug(debug_start, debug_line);
        result
    }

    fn emit_async_await_inner(
        &mut self,
        inner: &IrExpr,
        ctx: &mut AsyncCtx,
    ) -> Result<Option<Value>, CodegenError> {
        if let Ty::Task(result_ty) = &inner.ty {
            return Ok(Some(self.gen_join_task(inner, result_ty)?));
        }
        if let IrExprKind::Builtin { name, args } = &inner.kind {
            if name == "run_blocking" {
                let site = ctx.next_site + 1;
                ctx.next_site += 1;
                let resume = ctx.resume_labels[site - 1].clone();
                let slot = ctx
                    .child_ptrs
                    .get(site - 1)
                    .cloned()
                    .ok_or_else(|| CodegenError::Unsupported("missing blocking slot".into()))?;
                let closure = args
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing blocking closure".into()))?;
                let closure = self.gen_expr(closure)?;
                let Ty::Struct(closure_name) = &closure.ty else {
                    return Err(CodegenError::Unsupported(
                        "`spawn_blocking` requires a closure value".into(),
                    ));
                };
                let info = self
                    .program
                    .structs
                    .get(closure_name)
                    .cloned()
                    .ok_or_else(|| CodegenError::Unsupported("unknown closure struct".into()))?;
                let closure_ty = self.llvm_ty(&closure.ty)?;
                let captures: Vec<Ty> = info
                    .fields
                    .iter()
                    .skip(1)
                    .map(|field| field.ty.clone())
                    .collect();
                let result_ty = inner.ty.clone();
                let is_unit = matches!(result_ty, Ty::Unit | Ty::Never);
                let llvm_result_ty = if is_unit {
                    "void".to_string()
                } else {
                    self.llvm_ty(&result_ty)?
                };
                let id = self.next_continuation;
                self.next_continuation += 1;
                let thunk = format!("__saq_blocking_thunk_{id}");
                let mut text = format!(
                    "define internal void @{thunk}(ptr %closure, ptr %result) {{\nentry:\n  %code_slot = getelementptr inbounds {closure_ty}, ptr %closure, i32 0, i32 0\n  %code = load ptr, ptr %code_slot\n"
                );
                let mut operands = Vec::new();
                for (index, capture_ty) in captures.iter().enumerate() {
                    let llvm_ty = self.llvm_ty(capture_ty)?;
                    text.push_str(&format!(
                        "  %cap{index}_slot = getelementptr inbounds {closure_ty}, ptr %closure, i32 0, i32 {}\n  %cap{index} = load {llvm_ty}, ptr %cap{index}_slot\n",
                        index + 1
                    ));
                    operands.push(format!("{llvm_ty} %cap{index}"));
                }
                let call_args = operands.join(", ");
                if is_unit {
                    text.push_str(&format!("  call void %code({call_args})\n"));
                } else {
                    text.push_str(&format!(
                        "  %value = call {llvm_result_ty} %code({call_args})\n  store {llvm_result_ty} %value, ptr %result\n"
                    ));
                }
                text.push_str("  ret void\n}\n\n");
                self.deferred_functions.push(text);

                let closure_size_ptr = self.new_temp();
                let closure_size = self.new_temp();
                let closure_heap = self.new_temp();
                self.out.push_str(&format!(
                    "  {closure_size_ptr} = getelementptr {closure_ty}, ptr null, i32 1\n  {closure_size} = ptrtoint ptr {closure_size_ptr} to i64\n  {closure_heap} = call ptr @malloc(i64 {closure_size})\n  store {closure_ty} {}, ptr {closure_heap}\n",
                    closure.operand
                ));
                let result_heap = if is_unit {
                    "null".to_string()
                } else {
                    let result_size_ptr = self.new_temp();
                    let result_size = self.new_temp();
                    let result_heap = self.new_temp();
                    self.out.push_str(&format!(
                        "  {result_size_ptr} = getelementptr {llvm_result_ty}, ptr null, i32 1\n  {result_size} = ptrtoint ptr {result_size_ptr} to i64\n  {result_heap} = call ptr @malloc(i64 {result_size})\n"
                    ));
                    result_heap
                };
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call ptr @saq_blocking_submit(ptr {closure_heap}, ptr {result_heap}, ptr @{thunk})\n  store ptr {handle}, ptr {slot}\n"
                ));
                self.out
                    .push_str(&format!("  br label %{resume}\n{resume}:\n"));
                let loaded = self.new_temp();
                let done = self.new_temp();
                let pending_label = self.new_label();
                let park_label = self.new_label();
                let ready_label = self.new_label();
                self.out.push_str(&format!(
                    "  {loaded} = load ptr, ptr {slot}\n  {done} = call i32 @saq_blocking_is_done(ptr {loaded})\n  %blocking_done_{id} = icmp ne i32 {done}, 0\n  br i1 %blocking_done_{id}, label %{ready_label}, label %{pending_label}\n{pending_label}:\n  call void @saq_blocking_set_waiter(ptr {loaded})\n"
                ));
                let parked = self.new_temp();
                self.out.push_str(&format!(
                    "  {parked} = call i32 @saq_task_park()\n  %blocking_parked_{id} = icmp eq i32 {parked}, 1\n  br i1 %blocking_parked_{id}, label %{park_label}, label %{resume}\n{park_label}:\n  store i32 {site}, ptr {}\n{}  ret i32 2\n{ready_label}:\n",
                    ctx.state_field,
                    self.async_catch_pop_code()
                ));
                let result_ptr = self.new_temp();
                self.out.push_str(&format!(
                    "  {result_ptr} = call ptr @saq_blocking_take_result(ptr {loaded})\n"
                ));
                if is_unit {
                    self.out
                        .push_str(&format!("  call void @free(ptr {result_ptr})\n"));
                    self.terminated = false;
                    return Ok(None);
                }
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = load {llvm_result_ty}, ptr {result_ptr}\n  call void @free(ptr {result_ptr})\n"
                ));
                self.terminated = false;
                return Ok(Some(Value {
                    operand: value,
                    ty: result_ty,
                }));
            }
            if name == "yield_now" {
                let site = ctx.next_site + 1;
                ctx.next_site += 1;
                let resume = ctx.resume_labels[site - 1].clone();
                for arg in args {
                    self.gen_expr(arg)?;
                }
                self.out.push_str(&format!(
                    "  store i32 {site}, ptr {}\n{}  ret i32 0\n{resume}:\n",
                    ctx.state_field,
                    self.async_catch_pop_code()
                ));
                self.terminated = false;
                return Ok(None);
            }
            if name == "timer_sleep_ms" {
                self.emit_async_timer_sleep_ms(args, ctx)?;
                return Ok(None);
            }
            if name == "timer_park" {
                let site = ctx.next_site + 1;
                ctx.next_site += 1;
                let resume = ctx.resume_labels[site - 1].clone();
                let parked_label = self.new_label();
                let timer = args
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing timer handle".into()))?;
                let value = self.gen_expr(timer)?;
                let parked = self.new_temp();
                self.out.push_str(&format!(
                    "  {parked} = call i32 @saq_task_park_timer(i64 {})\n",
                    value.operand
                ));
                let did_park = self.new_temp();
                self.out.push_str(&format!(
                    "  {did_park} = icmp eq i32 {parked}, 1\n  br i1 {did_park}, label %{parked_label}, label %{resume}\n{parked_label}:\n  store i32 {site}, ptr {}\n{}  ret i32 2\n{resume}:\n",
                    ctx.state_field,
                    self.async_catch_pop_code()
                ));
                self.terminated = false;
                return Ok(None);
            }
            if name == "task_park" {
                let site = ctx.next_site + 1;
                ctx.next_site += 1;
                let resume = ctx.resume_labels[site - 1].clone();
                let parked_label = self.new_label();
                let parked = self.new_temp();
                self.out
                    .push_str(&format!("  {parked} = call i32 @saq_task_park()\n"));
                let did_park = self.new_temp();
                self.out.push_str(&format!(
                    "  {did_park} = icmp eq i32 {parked}, 1\n  br i1 {did_park}, label %{parked_label}, label %{resume}\n{parked_label}:\n  store i32 {site}, ptr {}\n{}  ret i32 2\n{resume}:\n",
                    ctx.state_field,
                    self.async_catch_pop_code()
                ));
                self.terminated = false;
                return Ok(None);
            }
            if name == "wait_io" {
                let site = ctx.next_site + 1;
                ctx.next_site += 1;
                let resume = ctx.resume_labels[site - 1].clone();
                let parked_label = self.new_label();
                let kind = args
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing wait kind".into()))?;
                let handle = args
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing wait handle".into()))?;
                let timeout = args
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing wait timeout".into()))?;
                let kind = self.gen_expr(kind)?;
                let handle = self.gen_expr(handle)?;
                let timeout = self.gen_expr(timeout)?;
                let parked = self.new_temp();
                self.out.push_str(&format!(
                    "  {parked} = call i32 @saq_task_wait_io(i32 {}, i64 {}, i64 {})\n",
                    kind.operand, handle.operand, timeout.operand
                ));
                let did_park = self.new_temp();
                self.out.push_str(&format!(
                    "  {did_park} = icmp eq i32 {parked}, 1\n  br i1 {did_park}, label %{parked_label}, label %{resume}\n{parked_label}:\n  store i32 {site}, ptr {}\n{}  ret i32 2\n{resume}:\n",
                    ctx.state_field,
                    self.async_catch_pop_code()
                ));
                self.terminated = false;
                return Ok(None);
            }
        }

        if let IrExprKind::Call {
            module,
            function,
            args,
            ..
        } = &inner.kind
        {
            if let Some((base_module, base_name, ret_ty)) = self.async_call_target(module, function)
            {
                let site = ctx.next_site + 1;
                ctx.next_site += 1;
                let poll = ctx.poll_labels[site - 1].clone();
                let resume = ctx.resume_labels[site - 1].clone();
                let pending = ctx.pending_labels[site - 1].clone();
                let child_slot = ctx.child_ptrs[site - 1].clone();
                let values = args
                    .iter()
                    .map(|arg| self.gen_expr(arg))
                    .collect::<Result<Vec<_>, _>>()?;
                let operands = values
                    .iter()
                    .map(|value| self.typed_operand(value))
                    .collect::<Result<Vec<_>, _>>()?
                    .join(", ");
                let base = symbol(&base_module, &base_name);
                let child = self.new_temp();
                self.out.push_str(&format!(
                    "  {child} = call ptr @{base}_create({operands})\n  store ptr {child}, ptr {child_slot}\n  br label %{poll}\n{poll}:\n"
                ));
                let child_loaded = self.new_temp();
                self.out
                    .push_str(&format!("  {child_loaded} = load ptr, ptr {child_slot}\n"));
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @{base}_poll(ptr {child_loaded})\n"
                ));
                let ready = self.new_temp();
                let parked = self.new_temp();
                let parked_label = self.new_label();
                self.out.push_str(&format!(
                    "  {ready} = icmp eq i32 {status}, 1\n  {parked} = icmp eq i32 {status}, 2\n  br i1 {ready}, label %{resume}, label %{parked_label}\n{parked_label}:\n  br i1 {parked}, label %{parked_label}_park, label %{pending}\n{parked_label}_park:\n  store i32 {site}, ptr {}\n{}  ret i32 2\n{pending}:\n  store i32 {site}, ptr {}\n{}  ret i32 0\n{resume}:\n",
                    ctx.state_field,
                    self.async_catch_pop_code(),
                    ctx.state_field,
                    self.async_catch_pop_code()
                ));
                self.terminated = false;
                let result = if ret_ty == Ty::Unit {
                    None
                } else {
                    let r = self.new_temp();
                    let llvm_ty = self.llvm_ty(&ret_ty)?;
                    self.out.push_str(&format!(
                        "  {r} = call {llvm_ty} @{base}_result(ptr {child_loaded})\n"
                    ));
                    Some(Value {
                        operand: r,
                        ty: ret_ty,
                    })
                };
                self.out.push_str(&format!(
                    "  call void @{base}_destroy(ptr {child_loaded})\n"
                ));
                return Ok(result);
            }
        }

        let value = self.gen_expr(inner)?;
        // An `await` that cannot be lowered to a state-machine suspension
        // (for example an imported async method whose body is not visible)
        // still consumes its site; define the resume label as a fallthrough so
        // the state dispatch stays well-formed.
        let site = ctx.next_site + 1;
        if site <= ctx.resume_labels.len() {
            ctx.next_site += 1;
            let poll = ctx.poll_labels[site - 1].clone();
            let resume = ctx.resume_labels[site - 1].clone();
            self.out.push_str(&format!(
                "  br label %{poll}\n{poll}:\n  br label %{resume}\n{resume}:\n"
            ));
            self.terminated = false;
        }
        Ok(Some(value))
    }

    fn gen_spawn_task(&mut self, call: &IrExpr, result_ty: &Ty) -> Result<Value, CodegenError> {
        let IrExprKind::Call {
            module,
            function,
            args,
            type_args,
        } = &call.kind
        else {
            return Err(CodegenError::Unsupported(
                "`spawn` requires a call expression".into(),
            ));
        };
        if !type_args.is_empty() {
            return Err(CodegenError::Unsupported(
                "generic spawn calls must be monomorphized first".into(),
            ));
        }
        let values = args
            .iter()
            .map(|arg| self.gen_expr(arg))
            .collect::<Result<Vec<_>, _>>()?;
        let operands = values
            .iter()
            .map(|value| self.typed_operand(value))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        let (base_module, base_name) = match self.async_call_target(module, function) {
            Some((target_module, target_name, _)) => (target_module, target_name),
            None => (module.clone(), function.clone()),
        };
        let base = symbol(&base_module, &base_name);
        let state = self.new_temp();
        self.out.push_str(&format!(
            "  {state} = call ptr @{base}_create({operands})\n"
        ));
        let result_fn = if *result_ty == Ty::Unit {
            "null".to_string()
        } else {
            format!("@{base}_result")
        };
        let handle = self.new_temp();
        self.out.push_str(&format!(
            "  {handle} = call ptr @saq_task_spawn(ptr {state}, ptr @{base}_poll, ptr {result_fn}, ptr @{base}_destroy)\n"
        ));
        if let Some(scope) = self.scope_stack.last().cloned() {
            let scope_handle = self.scope_handle(&scope);
            self.out.push_str(&format!(
                "  call void @saq_scope_add(ptr {scope_handle}, ptr {handle})\n"
            ));
        }
        Ok(Value {
            operand: handle,
            ty: Ty::Task(Box::new(result_ty.clone())),
        })
    }

    fn gen_join_task(&mut self, task: &IrExpr, result_ty: &Ty) -> Result<Value, CodegenError> {
        let handle = self.gen_expr(task)?;
        let state = self.new_temp();
        self.out.push_str(&format!(
            "  {state} = call ptr @saq_task_join(ptr {})\n",
            handle.operand
        ));
        let result = if *result_ty == Ty::Unit {
            None
        } else {
            let function = self.new_temp();
            self.out.push_str(&format!(
                "  {function} = call ptr @saq_task_result_fn(ptr {})\n",
                handle.operand
            ));
            let llvm_ty = self.llvm_ty(result_ty)?;
            let temp = self.new_temp();
            self.out.push_str(&format!(
                "  {temp} = call {llvm_ty} {function}(ptr {state})\n"
            ));
            Some(Value {
                operand: temp,
                ty: result_ty.clone(),
            })
        };
        self.out.push_str(&format!(
            "  call void @saq_task_destroy(ptr {})\n",
            handle.operand
        ));
        Ok(result.unwrap_or_else(Value::unit))
    }

    fn async_value_wrapper(
        &mut self,
        module: &str,
        name: &str,
        ty: &Ty,
    ) -> Result<String, CodegenError> {
        let key = format!("{module}::{name}");
        if let Some(wrapper) = self.async_value_wrappers.get(&key) {
            return Ok(wrapper.clone());
        }
        let (params, ret) = match ty {
            Ty::Fn { params, ret } => (params.clone(), (**ret).clone()),
            other => {
                return Err(CodegenError::Unsupported(format!(
                    "async function value has non-function type `{}`",
                    other.display()
                )))
            }
        };
        let wrapper = format!("__saq_async_value_{}", sanitize(&key));
        self.async_value_wrappers
            .insert(key.clone(), wrapper.clone());
        let base = symbol(module, name);
        let param_sig = params
            .iter()
            .enumerate()
            .map(|(index, param)| Ok(format!("{} %arg{index}", self.llvm_ty(param)?)))
            .collect::<Result<Vec<_>, CodegenError>>()?
            .join(", ");
        let args = params
            .iter()
            .enumerate()
            .map(|(index, param)| Ok(format!("{} %arg{index}", self.llvm_ty(param)?)))
            .collect::<Result<Vec<_>, CodegenError>>()?
            .join(", ");
        let ret_llvm = self.llvm_ret_ty(&ret)?;
        let ret_ty = self.llvm_ty(&ret)?;
        let mut body = String::new();
        body.push_str(&format!(
            "define {ret_llvm} @{wrapper}({param_sig}) {{
entry:
  %task = call ptr @{base}_create({args})
  br label %poll
poll:
  %status = call i32 @{base}_poll(ptr %task)
  %ready = icmp eq i32 %status, 1
  br i1 %ready, label %done, label %poll
done:
"
        ));
        let returns_value = !matches!(ret, Ty::Unit | Ty::Never);
        if returns_value {
            body.push_str(&format!(
                "  %value = call {ret_ty} @{base}_result(ptr %task)
"
            ));
        }
        body.push_str(&format!(
            "  call void @{base}_destroy(ptr %task)
"
        ));
        if returns_value {
            body.push_str(&format!(
                "  ret {ret_ty} %value
}}

"
            ));
        } else {
            body.push_str(
                "  ret void
}

",
            );
        }
        self.deferred_functions.push(body);
        Ok(wrapper)
    }

    fn gen_block_on_async(
        &mut self,
        module: &str,
        function: &str,
        args: &[IrExpr],
        ret_ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let values = args
            .iter()
            .map(|arg| self.gen_expr(arg))
            .collect::<Result<Vec<_>, _>>()?;
        let operands = values
            .iter()
            .map(|value| self.typed_operand(value))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        let base = symbol(module, function);
        let poll_label = self.new_label();
        let ready_label = self.new_label();
        let task = self.new_temp();
        self.out.push_str(&format!(
            "  {task} = call ptr @{base}_create({operands})\n  br label %{poll_label}\n{poll_label}:\n"
        ));
        let status = self.new_temp();
        self.out
            .push_str(&format!("  {status} = call i32 @{base}_poll(ptr {task})\n"));
        let ready = self.new_temp();
        self.out.push_str(&format!(
            "  {ready} = icmp eq i32 {status}, 1\n  br i1 {ready}, label %{ready_label}, label %{poll_label}\n{ready_label}:\n"
        ));
        let result = if *ret_ty == Ty::Unit {
            None
        } else {
            let r = self.new_temp();
            let llvm_ty = self.llvm_ty(ret_ty)?;
            self.out.push_str(&format!(
                "  {r} = call {llvm_ty} @{base}_result(ptr {task})\n"
            ));
            Some(Value {
                operand: r,
                ty: ret_ty.clone(),
            })
        };
        self.out
            .push_str(&format!("  call void @{base}_destroy(ptr {task})\n"));
        Ok(result.unwrap_or_else(Value::unit))
    }

    fn new_metadata(&mut self, text: String) -> usize {
        let id = self.next_metadata;
        self.next_metadata += 1;
        self.debug_metadata.push(format!("!{id} = {text}"));
        id
    }

    fn begin_debug_lines(
        &mut self,
        function_name: &str,
        is_async: bool,
        subprogram: Option<usize>,
    ) {
        self.debug_subprogram = subprogram;
        self.debug_async = is_async;
        self.debug_statement_cursor = 0;
        self.debug_await_cursor = 0;
        self.debug_statement_lines = self
            .options
            .debug_map
            .as_ref()
            .and_then(|map| map.statements.get(function_name))
            .cloned()
            .unwrap_or_default();
        self.debug_await_lines = self
            .options
            .debug_map
            .as_ref()
            .and_then(|map| map.awaits.get(function_name))
            .cloned()
            .unwrap_or_default();
    }

    fn next_statement_line(&mut self) -> Option<u32> {
        if self.debug_async {
            return None;
        }
        let line = self
            .debug_statement_lines
            .get(self.debug_statement_cursor)
            .copied();
        self.debug_statement_cursor += 1;
        line
    }

    fn next_async_statement_line(&mut self) -> Option<u32> {
        if !self.debug_async {
            return None;
        }
        let line = self
            .debug_statement_lines
            .get(self.debug_statement_cursor)
            .copied();
        self.debug_statement_cursor += 1;
        line
    }

    fn next_await_line(&mut self) -> Option<u32> {
        let line = self.debug_await_lines.get(self.debug_await_cursor).copied();
        self.debug_await_cursor += 1;
        line
    }

    fn debug_location(&mut self, line: u32) -> Option<usize> {
        let subprogram = self.debug_subprogram?;
        if let Some(id) = self.debug_locations.get(&(subprogram, line)) {
            return Some(*id);
        }
        let id = self.new_metadata(format!(
            "!DILocation(line: {line}, column: 0, scope: !{subprogram})"
        ));
        self.debug_locations.insert((subprogram, line), id);
        Some(id)
    }

    fn attach_statement_debug(&mut self, start: usize, line: Option<u32>) {
        let Some(location) = line.and_then(|line| self.debug_location(line)) else {
            return;
        };
        self.attach_debug_range(start, location);
    }

    fn attach_debug_range(&mut self, start: usize, location: usize) {
        let text = self.out[start..].to_string();
        let mut updated = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            let trimmed = line.trim();
            let instruction = line.starts_with("  ")
                && !trimmed.starts_with('#')
                && !trimmed.starts_with('}')
                && !trimmed.starts_with(';')
                && !trimmed.starts_with("i32 ")
                && !trimmed.ends_with('[')
                && !trimmed.starts_with(']')
                && !trimmed.is_empty();
            if instruction && !line.contains("!dbg") {
                updated.push_str(line.trim_end_matches('\n'));
                updated.push_str(&format!(", !dbg !{location}\n"));
            } else {
                updated.push_str(line);
            }
        }
        self.out.truncate(start);
        self.out.push_str(&updated);
    }

    fn emit_debug_header(&mut self, map: &crate::DebugMap) {
        let file = map.file.replace('\\', "\\\\").replace('"', "\\\"");
        let file_id = self.new_metadata(format!("!DIFile(filename: \"{file}\", directory: \"\")"));
        let cu_id = self.new_metadata(format!(
            "distinct !DICompileUnit(language: DW_LANG_C_plus_plus, file: !{file_id}, producer: \"saqima {}\", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)",
            env!("CARGO_PKG_VERSION")
        ));
        self.debug_file = Some(file_id);
        self.debug_cu = Some(cu_id);
    }

    fn emit_debug_tail(&mut self) {
        let Some(cu) = self.debug_cu else {
            return;
        };
        let dwarf = self.new_metadata("!{i32 7, !\"Dwarf Version\", i32 4}".to_string());
        let version = self.new_metadata("!{i32 7, !\"Debug Info Version\", i32 3}".to_string());
        self.out.push_str(&format!(
            "!llvm.dbg.cu = !{{!{cu}}}\n!llvm.module.flags = !{{!{dwarf}, !{version}}}\n"
        ));
        for metadata in &self.debug_metadata {
            self.out.push_str(metadata);
            self.out.push('\n');
        }
    }

    fn debug_function_line(&self, function: &IrFunction) -> u32 {
        self.options
            .debug_map
            .as_ref()
            .and_then(|map| map.functions.get(&function.name))
            .map(|function| function.line)
            .unwrap_or(1)
    }

    fn debug_function_metadata(
        &mut self,
        function: &IrFunction,
    ) -> Result<Option<(usize, usize, usize)>, CodegenError> {
        if self.debug_file.is_none() {
            return Ok(None);
        }
        let Some(debug_function) = self
            .options
            .debug_map
            .as_ref()
            .and_then(|map| map.functions.get(&function.name).cloned())
        else {
            return Ok(None);
        };
        let file = self.debug_file.expect("debug header");
        let mut types = Vec::new();
        if function.ret != Ty::Unit {
            types.push(format!("!{}", self.debug_type_metadata(&function.ret)?));
        } else {
            types.push("null".to_string());
        }
        for param in &function.params {
            types.push(format!("!{}", self.debug_type_metadata(&param.ty)?));
        }
        let tuple = self.new_metadata(format!("!{{{}}}", types.join(", ")));
        let subroutine = self.new_metadata(format!("!DISubroutineType(types: !{tuple})"));
        let symbol = symbol(&self.program.module, &function.name);
        let line = debug_function.line;
        let subprogram = self.new_metadata(format!(
            "distinct !DISubprogram(name: \"{}\", linkageName: \"{}\", scope: !{file}, file: !{file}, line: {line}, type: !{subroutine}, scopeLine: {line}, spFlags: DISPFlagDefinition, unit: !{})",
            escape_debug_string(&function.name),
            escape_debug_string(&symbol),
            self.debug_cu.unwrap_or(0),
        ));
        let location = self.new_metadata(format!(
            "!DILocation(line: {line}, column: 0, scope: !{subprogram})"
        ));
        let body_location = self.new_metadata(format!(
            "!DILocation(line: {}, column: 0, scope: !{subprogram})",
            line.saturating_add(1)
        ));
        Ok(Some((subprogram, location, body_location)))
    }

    fn debug_helper_metadata(
        &mut self,
        function: &IrFunction,
        suffix: &str,
        params: &[Ty],
        ret: &Ty,
    ) -> Result<Option<(usize, usize, usize)>, CodegenError> {
        if self.debug_file.is_none() {
            return Ok(None);
        }
        let Some(debug_function) = self
            .options
            .debug_map
            .as_ref()
            .and_then(|map| map.functions.get(&function.name).cloned())
        else {
            return Ok(None);
        };
        let file = self.debug_file.expect("debug header");
        let mut types = Vec::new();
        if *ret == Ty::Unit {
            types.push("null".to_string());
        } else {
            types.push(format!("!{}", self.debug_type_metadata(ret)?));
        }
        for param in params {
            types.push(format!("!{}", self.debug_type_metadata(param)?));
        }
        let tuple = self.new_metadata(format!("!{{{}}}", types.join(", ")));
        let subroutine = self.new_metadata(format!("!DISubroutineType(types: !{tuple})"));
        let symbol = format!(
            "{}_{}",
            symbol(&self.program.module, &function.name),
            suffix
        );
        let line = debug_function.line;
        let subprogram = self.new_metadata(format!(
            "distinct !DISubprogram(name: \"{}::{suffix}\", linkageName: \"{}\", scope: !{file}, file: !{file}, line: {line}, type: !{subroutine}, scopeLine: {line}, spFlags: DISPFlagDefinition, unit: !{})",
            escape_debug_string(&function.name),
            escape_debug_string(&symbol),
            self.debug_cu.unwrap_or(0),
        ));
        let location = self.new_metadata(format!(
            "!DILocation(line: {line}, column: 0, scope: !{subprogram})"
        ));
        let body_line = if suffix == "poll" {
            line.saturating_add(1)
        } else {
            line
        };
        let body_location = self.new_metadata(format!(
            "!DILocation(line: {body_line}, column: 0, scope: !{subprogram})"
        ));
        Ok(Some((subprogram, location, body_location)))
    }

    fn debug_async_state_type(
        &mut self,
        function: &IrFunction,
        base: &str,
    ) -> Result<usize, CodegenError> {
        let key = format!("async:{base}");
        if let Some(id) = self.debug_types.get(&key) {
            return Ok(*id);
        }
        let file = self.debug_file.unwrap_or(0);
        let mut fields: Vec<(String, Ty)> = vec![("state".to_string(), Ty::I32)];
        for local in &function.locals {
            fields.push((local.name.clone(), local.ty.clone()));
        }
        if !matches!(function.ret, Ty::Unit | Ty::Never) {
            fields.push(("result".to_string(), function.ret.clone()));
        }
        for word in 0..self.async_flags_words(function)? {
            fields.push((format!("flags{word}"), Ty::I32));
        }
        for index in 0..count_async_awaits(&function.body) {
            fields.push((
                format!("child{index}"),
                Ty::Ptr {
                    mutable: true,
                    inner: Box::new(Ty::Unit),
                },
            ));
        }

        let mut offset = 0usize;
        let mut max_align = 1usize;
        let mut members = Vec::new();
        for (name, ty) in fields {
            let (size, align) = type_size_align(self.program, &ty)?;
            offset = align_up(offset, align);
            let base_type = self.debug_type_metadata(&ty)?;
            let member = self.new_metadata(format!(
                "!DIDerivedType(tag: DW_TAG_member, name: \"{}\", scope: !{file}, file: !{file}, baseType: !{base_type}, size: {}, offset: {}, flags: DIFlagPublic)",
                escape_debug_string(&name),
                size * 8,
                offset * 8
            ));
            members.push(format!("!{member}"));
            offset += size;
            max_align = max_align.max(align);
        }
        let size = align_up(offset, max_align);
        let id = self.new_metadata(format!(
            "!DICompositeType(tag: DW_TAG_structure_type, name: \"async.{}\", scope: !{file}, file: !{file}, size: {}, align: {}, flags: DIFlagPublic, elements: !{{{}}})",
            escape_debug_string(base),
            size * 8,
            max_align * 8,
            members.join(", ")
        ));
        self.debug_types.insert(key, id);
        Ok(id)
    }

    fn emit_async_task_debug(
        &mut self,
        base: &str,
        function: &IrFunction,
        debug: Option<&(usize, usize, usize)>,
    ) -> Result<(), CodegenError> {
        let Some((subprogram, location, _)) = debug else {
            return Ok(());
        };
        let state_type = self.debug_async_state_type(function, base)?;
        let file = self.debug_file.unwrap_or(0);
        let pointer = self.new_metadata(format!(
            "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: !{state_type}, size: 64)"
        ));
        let line = self.debug_function_line(function);
        let variable = self.new_metadata(format!(
            "!DILocalVariable(name: \"task\", scope: !{subprogram}, file: !{file}, line: {line}, type: !{pointer})"
        ));
        let slot = self.new_temp();
        self.out.push_str(&format!(
            "  {slot} = alloca ptr\n  store ptr %task, ptr {slot}\n  #dbg_declare(ptr {slot}, !{variable}, !DIExpression(), !{location})\n"
        ));
        Ok(())
    }

    fn debug_type_metadata(&mut self, ty: &Ty) -> Result<usize, CodegenError> {
        let key = ty.display();
        if let Some(id) = self.debug_types.get(&key) {
            return Ok(*id);
        }
        let file = self.debug_file.unwrap_or(0);
        let id = match ty {
            Ty::Unit => self.new_metadata(
                "!DIBasicType(name: \"void\", size: 0, encoding: DW_ATE_signed)".to_string(),
            ),
            Ty::Bool => self.new_metadata(
                "!DIBasicType(name: \"bool\", size: 8, encoding: DW_ATE_boolean)".to_string(),
            ),
            Ty::I8 => self.debug_basic("i8", 8, "DW_ATE_signed"),
            Ty::I16 => self.debug_basic("i16", 16, "DW_ATE_signed"),
            Ty::I32 => self.debug_basic("i32", 32, "DW_ATE_signed"),
            Ty::I64 => self.debug_basic("i64", 64, "DW_ATE_signed"),
            Ty::I128 => self.debug_basic("i128", 128, "DW_ATE_signed"),
            Ty::U8 => self.debug_basic("u8", 8, "DW_ATE_unsigned"),
            Ty::U16 => self.debug_basic("u16", 16, "DW_ATE_unsigned"),
            Ty::U32 => self.debug_basic("u32", 32, "DW_ATE_unsigned"),
            Ty::U64 => self.debug_basic("u64", 64, "DW_ATE_unsigned"),
            Ty::U128 => self.debug_basic("u128", 128, "DW_ATE_unsigned"),
            Ty::Usize => self.debug_basic("usize", 64, "DW_ATE_unsigned"),
            Ty::Isize => self.debug_basic("isize", 64, "DW_ATE_signed"),
            Ty::F32 => self.debug_basic("f32", 32, "DW_ATE_float"),
            Ty::F64 => self.debug_basic("f64", 64, "DW_ATE_float"),
            Ty::Char => self.debug_basic("char", 32, "DW_ATE_signed"),
            Ty::Str => self.debug_basic("str", 0, "DW_ATE_signed"),
            Ty::String => self.new_metadata(format!(
                "!DICompositeType(tag: DW_TAG_structure_type, name: \"String\", scope: !{file}, file: !{file}, flags: DIFlagPublic)"
            )),
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => {
                let base = self.debug_type_metadata(inner)?;
                self.new_metadata(format!(
                    "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: !{base}, size: 64)"
                ))
            }
            Ty::Fn { .. } => self.new_metadata(
                "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: null, size: 64)".to_string(),
            ),
            Ty::Array(element, len) => {
                let base = self.debug_type_metadata(element)?;
                let (size, _) = type_size_align(self.program, ty)?;
                let _ = len;
                self.new_metadata(format!(
                    "!DICompositeType(tag: DW_TAG_array_type, baseType: !{base}, size: {}, flags: DIFlagPublic)",
                    size * 8
                ))
            }
            Ty::Struct(name) | Ty::Generic(name, _) | Ty::Enum(name) => {
                let tag = if matches!(ty, Ty::Enum(_)) {
                    "DW_TAG_enumeration_type"
                } else {
                    "DW_TAG_structure_type"
                };
                self.new_metadata(format!(
                    "!DICompositeType(tag: {tag}, name: \"{}\", scope: !{file}, file: !{file}, flags: DIFlagPublic)",
                    escape_debug_string(name)
                ))
            }
            Ty::Dyn { traits, .. } => self.new_metadata(format!(
                "!DICompositeType(tag: DW_TAG_structure_type, name: \"dyn {}\", scope: !{file}, file: !{file}, flags: DIFlagPublic)",
                escape_debug_string(&traits.iter().cloned().collect::<Vec<_>>().join(" + "))
            )),
            Ty::Task(_) => self.new_metadata(format!(
                "!DICompositeType(tag: DW_TAG_structure_type, name: \"Task\", scope: !{file}, file: !{file}, flags: DIFlagPublic)"
            )),
            Ty::Param(name) => self.new_metadata(format!(
                "!DICompositeType(tag: DW_TAG_structure_type, name: \"{}\", scope: !{file}, file: !{file}, flags: DIFlagPublic)",
                escape_debug_string(name)
            )),
            Ty::Never | Ty::Error => self.debug_basic("void", 0, "DW_ATE_signed"),
        };
        self.debug_types.insert(key, id);
        Ok(id)
    }

    fn debug_basic(&mut self, name: &str, size: u32, encoding: &str) -> usize {
        self.new_metadata(format!(
            "!DIBasicType(name: \"{name}\", size: {size}, encoding: {encoding})"
        ))
    }

    /// A failed guard returns ownership to the scrutinee for the next arm;
    /// clear the binding flags without running destructors.
    fn clear_pattern_bindings(&mut self, locals: &[LocalId]) {
        for id in locals {
            self.sync_set_flag(*id, false);
            if let Some(bit) = self.active_drop_bits.get(id).copied() {
                if let Some(flags) = self.active_drop_flags.clone() {
                    self.async_set_flag(&flags, bit, false);
                }
            }
        }
    }

    /// Pattern bindings take ownership of the matched payload. Mark the local
    /// droppable so the arm cleanup (sync or async) can release it.
    fn mark_pattern_binding(&mut self, id: LocalId) {
        self.sync_set_flag(id, true);
        if let Some(bit) = self.active_drop_bits.get(&id).copied() {
            if let Some(flags) = self.active_drop_flags.clone() {
                self.async_set_flag(&flags, bit, true);
            }
        }
    }

    fn sync_set_flag(&mut self, id: LocalId, value: bool) {
        if !self.sync_active {
            return;
        }
        let (Some(flags), Some(bit)) = (
            self.sync_flags.clone(),
            self.sync_drop_bits.get(&id).copied(),
        ) else {
            return;
        };
        let pointer = self.flag_word_pointer(&flags, bit);
        let mask = 1i32 << (bit % 32);
        let current = self.new_temp();
        let updated = self.new_temp();
        self.out
            .push_str(&format!("  {current} = load i32, ptr {pointer}\n"));
        if value {
            self.out
                .push_str(&format!("  {updated} = or i32 {current}, {mask}\n"));
        } else {
            let clear = !mask;
            self.out
                .push_str(&format!("  {updated} = and i32 {current}, {clear}\n"));
        }
        self.out
            .push_str(&format!("  store i32 {updated}, ptr {pointer}\n"));
    }

    fn emit_sync_drop_local(&mut self, id: LocalId) -> Result<(), CodegenError> {
        if !self.sync_active {
            return Ok(());
        }
        let Some(bit) = self.sync_drop_bits.get(&id).copied() else {
            return Ok(());
        };
        let Some(flags) = self.sync_flags.clone() else {
            return Ok(());
        };
        let Some((slot, ty)) = self.locals.get(&id).cloned() else {
            return Ok(());
        };
        let mask = 1i32 << (bit % 32);
        let mask_value = self.load_flag_word(&flags, bit);
        let selected = self.new_temp();
        let present = self.new_temp();
        let drop_label = self.new_label();
        let done_label = self.new_label();
        self.out.push_str(&format!(
            "  {selected} = and i32 {mask_value}, {mask}\n  {present} = icmp ne i32 {selected}, 0\n  br i1 {present}, label %{drop_label}, label %{done_label}\n{drop_label}:\n"
        ));
        self.emit_drop_plan(&slot, &ty, &flags, &mask_value, bit)?;
        self.sync_set_flag(id, false);
        self.out
            .push_str(&format!("  br label %{done_label}\n{done_label}:\n"));
        Ok(())
    }

    fn emit_sync_scope_drops(&mut self, locals: &[LocalId]) -> Result<(), CodegenError> {
        for id in locals.iter().rev() {
            self.emit_sync_drop_local(*id)?;
        }
        Ok(())
    }

    fn emit_sync_drops_to_depth(&mut self, depth: usize) -> Result<(), CodegenError> {
        let scopes = self.sync_block_scopes.clone();
        for scope in scopes.iter().skip(depth).rev() {
            self.emit_sync_scope_drops(scope)?;
        }
        Ok(())
    }

    fn emit_sync_drops(&mut self) -> Result<(), CodegenError> {
        let Some(locals) = self.sync_drop_locals.clone() else {
            return Ok(());
        };
        for (id, _) in locals.iter().rev() {
            self.emit_sync_drop_local(*id)?;
        }
        Ok(())
    }

    fn scope_handle(&mut self, scope: &ScopeRef) -> String {
        if let Some(slot) = &scope.state_slot {
            let value = self.new_temp();
            self.out
                .push_str(&format!("  {value} = load ptr, ptr {slot}\n"));
            value
        } else {
            scope.handle.clone()
        }
    }

    fn emit_scope_cleanup(&mut self, cancel: bool) -> Result<(), CodegenError> {
        self.emit_scope_cleanup_to_depth(0, cancel)
    }

    fn emit_scope_cleanup_to_depth(
        &mut self,
        depth: usize,
        cancel: bool,
    ) -> Result<(), CodegenError> {
        let mut scopes = Vec::new();
        while self.scope_stack.len() > depth {
            if let Some(scope) = self.scope_stack.pop() {
                scopes.push(scope);
            }
        }
        for scope in scopes.iter().rev() {
            let handle = self.scope_handle(scope);
            if cancel {
                self.out
                    .push_str(&format!("  call void @saq_scope_cancel(ptr {handle})\n"));
            }
            self.out
                .push_str(&format!("  call void @saq_scope_end(ptr {handle})\n"));
        }
        Ok(())
    }

    fn emit_effect_pops(&mut self, count: usize) {
        for _ in 0..count {
            self.out.push_str("  call void @saq_effect_pop()\n");
        }
    }

    /// Emit cleanup calls for the current scope/process stacks without
    /// mutating the emitter state.  Used on the error path of `?`, where the
    /// success path still needs those scopes to remain active.
    fn emit_scope_calls_for_current_stack(&mut self, cancel: bool) {
        let scopes = self.scope_stack.clone();
        for scope in scopes.iter().rev() {
            let handle = self.scope_handle(scope);
            if cancel {
                self.out
                    .push_str(&format!("  call void @saq_scope_cancel(ptr {handle})\n"));
            }
            self.out
                .push_str(&format!("  call void @saq_scope_end(ptr {handle})\n"));
        }
        let process_scopes = self.process_scope_stack.clone();
        for scope in process_scopes.iter().rev() {
            self.out.push_str(&format!(
                "  call void @saq_process_scope_end(ptr {scope})\n"
            ));
        }
    }

    fn emit_effect_pops_to_depth(&mut self, depth: usize) {
        let count = self.effect_depth.saturating_sub(depth);
        self.emit_effect_pops(count);
        self.effect_depth = self.effect_depth.min(depth);
    }

    fn push_loop_context(&mut self) {
        self.loop_catch_depths.push(self.total_catch_depth());
        self.loop_effect_depths.push(self.effect_depth);
        self.loop_scope_stack_depths.push(self.scope_stack.len());
    }

    fn pop_loop_context(&mut self) {
        self.loop_catch_depths.pop();
        self.loop_effect_depths.pop();
        self.loop_scope_stack_depths.pop();
    }

    fn emit_struct_invariants(
        &mut self,
        name: &str,
        slot: &str,
        type_args: &[Ty],
    ) -> Result<(), CodegenError> {
        let Some(info) = self.program.structs.get(name).cloned() else {
            return Ok(());
        };
        let Some(self_local) = info.invariant_self else {
            return Ok(());
        };
        if info.invariants.is_empty() {
            return Ok(());
        }
        if info.generic_params.len() != type_args.len() {
            return Err(CodegenError::Unsupported(format!(
                "struct invariant `{name}` expects {} type argument(s), found {}",
                info.generic_params.len(),
                type_args.len()
            )));
        }
        let substitution: BTreeMap<String, Ty> = info
            .generic_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        let self_ty = if type_args.is_empty() {
            Ty::Struct(name.to_string())
        } else {
            Ty::Generic(name.to_string(), type_args.to_vec())
        };
        let previous = self.locals.insert(self_local, (slot.to_string(), self_ty));
        let previous_bit = self.sync_drop_bits.remove(&self_local);
        let mut result = Ok(());
        for invariant in &info.invariants {
            let mut ir = IrExpr::from(invariant);
            substitute_expr(&mut ir, &substitution);
            if let Err(error) =
                self.emit_contract_assertions(std::slice::from_ref(&ir), "invariant", name)
            {
                result = Err(error);
                break;
            }
        }
        match previous {
            Some(previous) => {
                self.locals.insert(self_local, previous);
            }
            None => {
                self.locals.remove(&self_local);
            }
        }
        if let Some(bit) = previous_bit {
            self.sync_drop_bits.insert(self_local, bit);
        }
        result
    }

    fn invariant_place(
        &mut self,
        target: &IrExpr,
        stored_place: &str,
    ) -> Result<Option<(String, String, Vec<Ty>)>, CodegenError> {
        match &target.kind {
            IrExprKind::Local(_) => {
                let Some((name, args)) = struct_name_args(&target.ty) else {
                    return Ok(None);
                };
                Ok(Some((name, stored_place.to_string(), args)))
            }
            IrExprKind::Field { base, .. } => {
                let Some((name, args)) = struct_name_args(&base.ty) else {
                    return Ok(None);
                };
                let pointer = match &base.ty {
                    Ty::Struct(_) | Ty::Generic(_, _) => self.gen_place(base)?,
                    Ty::Ref { .. } | Ty::Ptr { .. } => self.gen_expr(base)?.operand,
                    _ => return Ok(None),
                };
                Ok(Some((name, pointer, args)))
            }
            IrExprKind::Index { .. }
            | IrExprKind::Unary {
                op: UnOp::Deref, ..
            } => {
                let Some((name, args)) = struct_name_args(&target.ty) else {
                    return Ok(None);
                };
                Ok(Some((name, stored_place.to_string(), args)))
            }
            _ => Ok(None),
        }
    }

    fn emit_contract_assertions(
        &mut self,
        exprs: &[IrExpr],
        label: &str,
        function: &str,
    ) -> Result<(), CodegenError> {
        for expr in exprs {
            let value = self.gen_expr(expr)?;
            if value.ty != Ty::Bool {
                continue;
            }
            let pass = self.new_label();
            let fail = self.new_label();
            let message = self.string_literal(&format!("{label} failed in `{function}`"));
            let panic = if self.options.panic_abort {
                "saq_panic_abort"
            } else {
                "saq_panic"
            };
            self.out.push_str(&format!(
                "  br i1 {}, label %{pass}, label %{fail}\n{fail}:\n  call void @{panic}(ptr {message})\n  unreachable\n{pass}:\n",
                value.operand
            ));
            self.terminated = false;
        }
        Ok(())
    }

    fn emit_contract_result_store(&mut self, value: Option<&Value>) -> Result<(), CodegenError> {
        let Some(contract) = self.active_contract.clone() else {
            return Ok(());
        };
        let (Some(result), Some(value)) = (contract.result, value) else {
            return Ok(());
        };
        if value.ty == Ty::Unit {
            return Ok(());
        }
        let Some((slot, ty)) = self.locals.get(&result).cloned() else {
            return Ok(());
        };
        let llvm_ty = self.llvm_ty(&ty)?;
        self.out.push_str(&format!(
            "  store {llvm_ty} {}, ptr {slot}\n",
            value.operand
        ));
        Ok(())
    }

    fn emit_active_ensures(&mut self) -> Result<(), CodegenError> {
        let Some(contract) = self.active_contract.clone() else {
            return Ok(());
        };
        if contract.ensures.is_empty() {
            return Ok(());
        }
        self.emit_contract_assertions(&contract.ensures, "ensures", &contract.function)
    }

    fn emit_function(&mut self, function: &IrFunction) -> Result<(), CodegenError> {
        self.sync_active = true;
        self.locals.clear();
        self.break_targets.clear();
        self.current_ret = Some(function.ret.clone());
        self.terminated = false;
        let aliased = box_get_aliased_locals(&function.body);
        self.sync_drop_locals = if function.is_async {
            None
        } else {
            Some(
                function
                    .locals
                    .iter()
                    .filter(|local| {
                        !aliased.contains(&local.id) && Some(local.id) != function.contract_result
                    })
                    .map(|local| (local.id, local.ty.clone()))
                    .collect(),
            )
        };
        self.sync_drop_bits.clear();
        self.sync_flags = None;
        self.sync_block_scopes.clear();
        self.loop_scope_depths.clear();
        self.loop_effect_depths.clear();
        self.loop_scope_stack_depths.clear();
        self.effect_depth = 0;
        if !function.is_async {
            let mut bit = 0u32;
            for local in &function.locals {
                if aliased.contains(&local.id)
                    || Some(local.id) == function.contract_result
                    || self.drop_plan(&local.ty).is_none()
                {
                    continue;
                }
                self.sync_drop_bits.insert(local.id, bit);
                bit += 1;
            }
            if bit > 0 {
                self.sync_flags = Some("%sync_flags".to_string());
            }
        }
        let debug = self.debug_function_metadata(function)?;
        let debug_subprogram = debug.as_ref().map(|(subprogram, _, _)| *subprogram);
        self.begin_debug_lines(&function.name, false, debug_subprogram);
        let debug_entry = debug.as_ref().map(|(_, location, _)| *location);
        let debug_body = debug.as_ref().map(|(_, _, location)| *location);
        let function_start = self.out.len();

        let ret_ty = self.llvm_ret_ty(&function.ret)?;
        let params = function
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| Ok(format!("{} %arg{index}", self.llvm_ty(&param.ty)?)))
            .collect::<Result<Vec<String>, CodegenError>>()?
            .join(", ");
        let symbol = symbol(&self.program.module, &function.name);
        let dbg = debug
            .map(|(subprogram, _, _)| format!(" !dbg !{subprogram}"))
            .unwrap_or_default();
        let inline = if should_always_inline(function) {
            " alwaysinline"
        } else {
            ""
        };
        self.out.push_str(&format!(
            "define {ret_ty} @{symbol}({params}){inline}{dbg} {{\n"
        ));
        self.out.push_str("entry:\n");

        for local in &function.locals {
            let ty = self.llvm_ty_local(&local.ty)?;
            let name = format!("%v{}", local.id.0);
            self.out.push_str(&format!("  {name} = alloca {ty}\n"));
            self.locals.insert(local.id, (name, local.ty.clone()));
        }
        if self.sync_flags.is_some() {
            let words = flag_word_count(self.sync_drop_bits.values().copied(), None);
            self.out
                .push_str(&format!("  %sync_flags = alloca [{words} x i32]\n"));
            for word in 0..words {
                let pointer = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = getelementptr i32, ptr %sync_flags, i32 {word}\n  store i32 0, ptr {pointer}\n"
                ));
            }
        }
        if let Some((subprogram, location, _)) = debug {
            let file = self.debug_file.unwrap_or(0);
            for local in &function.locals {
                let Some((slot, ty)) = self.locals.get(&local.id).cloned() else {
                    continue;
                };
                let type_id = self.debug_type_metadata(&ty)?;
                let variable = self.new_metadata(format!(
                    "!DILocalVariable(name: \"{}\", scope: !{subprogram}, file: !{file}, line: {line}, type: !{type_id})",
                    escape_debug_string(&local.name),
                    line = self.debug_function_line(function),
                ));
                self.out.push_str(&format!(
                    "  #dbg_declare(ptr {slot}, !{variable}, !DIExpression(), !{location})\n"
                ));
            }
        }

        for (index, _param) in function.params.iter().enumerate() {
            let Some(local) = function.locals.get(index) else {
                continue;
            };
            let (slot, ty) = self
                .locals
                .get(&local.id)
                .cloned()
                .ok_or_else(|| CodegenError::Unsupported("missing parameter local".into()))?;
            let llvm_ty = self.llvm_ty(&ty)?;
            self.out
                .push_str(&format!("  store {llvm_ty} %arg{index}, ptr {slot}\n"));
        }
        for index in 0..function.params.len() {
            if let Some(local) = function.locals.get(index) {
                if self.sync_drop_bits.contains_key(&local.id) {
                    self.sync_set_flag(local.id, true);
                }
            }
        }

        self.active_contract = if function.ensures.is_empty() {
            None
        } else {
            Some(ActiveContract {
                function: function.name.clone(),
                ensures: function.ensures.clone(),
                result: function.contract_result,
            })
        };
        if !function.requires.is_empty() {
            self.emit_contract_assertions(&function.requires, "requires", &function.name)?;
        }

        let body_start = self.out.len();
        let tail = self.emit_block_value(&function.body)?;
        if !self.terminated {
            self.emit_contract_result_store(tail.as_ref())?;
            self.emit_active_ensures()?;
            self.emit_sync_drops()?;
            match (&function.ret, tail) {
                (Ty::Unit, _) => self.out.push_str("  ret void\n"),
                (Ty::Never, _) => self.out.push_str("  unreachable\n"),
                (_, Some(value)) => {
                    let ty = self.llvm_ty(&value.ty)?;
                    self.out
                        .push_str(&format!("  ret {ty} {}\n", value.operand));
                }
                (_, None) => self.out.push_str("  unreachable\n"),
            }
        }
        self.attach_debug_to_calls(function_start, body_start, debug_entry, debug_body);
        self.out.push_str("}\n\n");
        self.active_contract = None;
        Ok(())
    }

    fn attach_debug_to_calls(
        &mut self,
        start: usize,
        body_start: usize,
        entry: Option<usize>,
        body: Option<usize>,
    ) {
        if entry.is_none() && body.is_none() {
            return;
        }
        let text = self.out[start..].to_string();
        let mut updated = String::with_capacity(text.len());
        let mut offset = start;
        for line in text.split_inclusive('\n') {
            let location = if offset >= body_start {
                body.or(entry)
            } else {
                entry.or(body)
            };
            let trimmed = line.trim();
            let instruction = line.starts_with("  ")
                && !trimmed.starts_with('#')
                && !trimmed.starts_with('}')
                && !trimmed.starts_with(';')
                && !trimmed.starts_with("i32 ")
                && !trimmed.ends_with('[')
                && !trimmed.starts_with(']')
                && !trimmed.is_empty();
            if let (Some(location), true) = (location, instruction) {
                if !line.contains("!dbg") {
                    updated.push_str(line.trim_end_matches('\n'));
                    updated.push_str(&format!(", !dbg !{location}\n"));
                    offset += line.len();
                    continue;
                }
            }
            updated.push_str(line);
            offset += line.len();
        }
        self.out.truncate(start);
        self.out.push_str(&updated);
    }

    fn emit_allocator_configure(&mut self) {
        let mode = match self.options.allocator.mode {
            AllocatorMode::System => 0,
            AllocatorMode::Tracking => 1,
        };
        let fail_after = self
            .options
            .allocator
            .fail_after
            .map(|value| value.min(i64::MAX as u64) as i64)
            .unwrap_or(-1);
        self.out.push_str(&format!(
            "  call void @saq_allocator_configure(i32 {mode}, i64 {fail_after})\n"
        ));
    }

    fn emit_main_wrapper(&mut self) -> Result<(), CodegenError> {
        let entry = self
            .options
            .entry_function
            .as_deref()
            .unwrap_or("main")
            .to_string();
        let Some(main) = self.resolved.get(&entry).cloned() else {
            return Ok(());
        };
        if !main.params.is_empty() || !main.generic_params.is_empty() {
            return Ok(());
        }
        let symbol = symbol(&self.program.module, &entry);
        if main.is_async {
            if !self.options.panic_abort {
                self.out.push_str("define i32 @main() {\n");
                self.emit_allocator_configure();
                self.out
                    .push_str(&format!("  %saq_main_task = call ptr @{symbol}_create()\n"));
                match &main.ret {
                    Ty::I32 => {
                        self.out.push_str(&format!(
                            "  %saq_main_value = call i32 @saq_panic_guard_async_i32(ptr %saq_main_task, ptr @{symbol}_poll, ptr @{symbol}_result)\n"
                        ));
                    }
                    _ => {
                        self.out.push_str(&format!(
                            "  %saq_main_guard = call i32 @saq_panic_guard_async_void(ptr %saq_main_task, ptr @{symbol}_poll)\n"
                        ));
                    }
                }
                self.out.push_str(&format!(
                    "  call void @{symbol}_destroy(ptr %saq_main_task)\n  call i32 @saq_executor_shutdown()\n  %saq_panicked = call i32 @saq_panicked()\n  %saq_did_panic = icmp ne i32 %saq_panicked, 0\n"
                ));
                match &main.ret {
                    Ty::I32 => {
                        self.out.push_str(
                            "  %saq_final = select i1 %saq_did_panic, i32 101, i32 %saq_main_value\n  ret i32 %saq_final\n}\n\n",
                        );
                    }
                    _ => {
                        self.out.push_str(
                            "  %saq_final = select i1 %saq_did_panic, i32 101, i32 0\n  ret i32 %saq_final\n}\n\n",
                        );
                    }
                }
                return Ok(());
            }
            let poll_label = self.new_label();
            let ready_label = self.new_label();
            self.out.push_str("define i32 @main() {\n");
            self.emit_allocator_configure();
            self.out.push_str(&format!(
                "  %saq_main_task = call ptr @{symbol}_create()\n  br label %{poll_label}\n{poll_label}:\n"
            ));
            self.out.push_str(&format!(
                "  %saq_main_status = call i32 @{symbol}_poll(ptr %saq_main_task)\n"
            ));
            self.out.push_str(&format!(
                "  %saq_main_done = icmp eq i32 %saq_main_status, 1\n  br i1 %saq_main_done, label %{ready_label}, label %{poll_label}\n{ready_label}:\n"
            ));
            match &main.ret {
                Ty::I32 => {
                    self.out.push_str(&format!(
                        "  %saq_main_value = call i32 @{symbol}_result(ptr %saq_main_task)\n"
                    ));
                    self.out.push_str(&format!(
                        "  call void @{symbol}_destroy(ptr %saq_main_task)\n  call i32 @saq_executor_shutdown()\n  %saq_panicked = call i32 @saq_panicked()\n  %saq_did_panic = icmp ne i32 %saq_panicked, 0\n  %saq_final = select i1 %saq_did_panic, i32 101, i32 %saq_main_value\n  ret i32 %saq_final\n}}\n\n"
                    ));
                }
                Ty::Unit => {
                    self.out.push_str(&format!(
                        "  call void @{symbol}_destroy(ptr %saq_main_task)\n  call i32 @saq_executor_shutdown()\n  %saq_panicked = call i32 @saq_panicked()\n  %saq_did_panic = icmp ne i32 %saq_panicked, 0\n  %saq_final = select i1 %saq_did_panic, i32 101, i32 0\n  ret i32 %saq_final\n}}\n\n"
                    ));
                }
                _ => {
                    self.out.push_str(&format!(
                        "  call void @{symbol}_destroy(ptr %saq_main_task)\n  call i32 @saq_executor_shutdown()\n  %saq_panicked = call i32 @saq_panicked()\n  %saq_did_panic = icmp ne i32 %saq_panicked, 0\n  %saq_final = select i1 %saq_did_panic, i32 101, i32 0\n  ret i32 %saq_final\n}}\n\n"
                    ));
                }
            }
            // The remaining wrapper body is skipped for async main.
            return Ok(());
        }
        match &main.ret {
            Ty::I32 => {
                self.out.push_str("define i32 @main() {\n");
                self.emit_allocator_configure();
                if self.options.panic_abort {
                    self.out
                        .push_str(&format!("  %saq_main_result = call i32 @{symbol}()\n"));
                    self.out.push_str(
                        "  call i32 @saq_executor_shutdown()\n  ret i32 %saq_main_result\n}\n\n",
                    );
                } else {
                    self.out.push_str(&format!(
                        "  %saq_main_result = call i32 @saq_panic_guard(ptr @{symbol})\n"
                    ));
                    self.out.push_str(
                        "  call i32 @saq_executor_shutdown()\n  %saq_panicked = call i32 @saq_panicked()\n  %saq_did_panic = icmp ne i32 %saq_panicked, 0\n  %saq_final = select i1 %saq_did_panic, i32 101, i32 %saq_main_result\n  ret i32 %saq_final\n}\n\n",
                    );
                }
            }
            Ty::Unit => {
                self.out.push_str("define i32 @main() {\n");
                self.emit_allocator_configure();
                if self.options.panic_abort {
                    self.out.push_str(&format!("  call void @{symbol}()\n"));
                    self.out
                        .push_str("  call i32 @saq_executor_shutdown()\n  ret i32 0\n}\n\n");
                } else {
                    self.out.push_str(&format!(
                        "  %saq_main_guard = call i32 @saq_panic_guard_void(ptr @{symbol})\n"
                    ));
                    self.out.push_str(
                        "  call i32 @saq_executor_shutdown()\n  %saq_panicked = call i32 @saq_panicked()\n  %saq_child_panic = icmp ne i32 %saq_panicked, 0\n  %saq_guard_panic = icmp eq i32 %saq_main_guard, 101\n  %saq_did_panic = or i1 %saq_child_panic, %saq_guard_panic\n  %saq_final = select i1 %saq_did_panic, i32 101, i32 0\n  ret i32 %saq_final\n}\n\n",
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn emit_globals(&mut self) {
        if self.options.effect_runtime {
            self.globals.push(
                "@.fmt_effect_missing = private unnamed_addr constant [30 x i8] c\"missing effect handler id %d\\0A\\00\""
                    .to_string(),
            );
        }
        for global in &self.vtable_globals {
            self.globals.push(global.clone());
        }
        self.globals
            .push("@.fmt_i32 = private unnamed_addr constant [3 x i8] c\"%d\\00\"".to_string());
        self.globals.push(
            "@.fmt_i32_nl = private unnamed_addr constant [4 x i8] c\"%d\\0A\\00\"".to_string(),
        );
        self.globals
            .push("@.fmt_i64 = private unnamed_addr constant [5 x i8] c\"%lld\\00\"".to_string());
        self.globals.push(
            "@.fmt_i64_nl = private unnamed_addr constant [6 x i8] c\"%lld\\0A\\00\"".to_string(),
        );
        self.globals
            .push("@.fmt_f64 = private unnamed_addr constant [3 x i8] c\"%f\\00\"".to_string());
        self.globals.push(
            "@.fmt_f64_nl = private unnamed_addr constant [4 x i8] c\"%f\\0A\\00\"".to_string(),
        );
        self.globals
            .push("@.fmt_str = private unnamed_addr constant [3 x i8] c\"%s\\00\"".to_string());
        self.globals.push(
            "@.fmt_str_nl = private unnamed_addr constant [4 x i8] c\"%s\\0A\\00\"".to_string(),
        );

        for (label, value) in &self.strings {
            let len = value.len() + 1;
            self.globals.push(format!(
                "{label} = private unnamed_addr constant [{len} x i8] c\"{}\\00\"",
                escape_llvm_string(value)
            ));
        }

        for global in &self.globals {
            self.out.push_str(global);
            self.out.push('\n');
        }
    }

    fn close_process_scopes(&mut self) {
        while let Some(scope) = self.process_scope_stack.pop() {
            self.out.push_str(&format!(
                "  call void @saq_process_scope_end(ptr {scope})\n"
            ));
        }
    }

    fn gen_resumable_catch(
        &mut self,
        body: &IrBlock,
        param: LocalId,
        handler: &IrBlock,
    ) -> Result<Value, CodegenError> {
        let buffer = self.new_temp();
        self.out
            .push_str(&format!("  {buffer} = alloca [512 x i8], align 16\n"));
        let state_slot = self.new_temp();
        self.out.push_str(&format!(
            "  {state_slot} = alloca i32\n  store i32 0, ptr {state_slot}\n"
        ));
        let status = self.new_temp();
        self.out
            .push_str(&format!("  {status} = call i32 @setjmp(ptr {buffer})\n"));
        let panicked = self.new_temp();
        self.out
            .push_str(&format!("  {panicked} = icmp ne i32 {status}, 0\n"));
        let body_entry = self.new_label();
        let dispatch = self.new_label();
        let handler_label = self.new_label();
        let merge = self.new_label();
        let resume_reentry = self.new_label();
        let done = self.new_label();
        let stmt_labels: Vec<String> = body.stmts.iter().map(|_| self.new_label()).collect();
        let tail_label = body.tail.as_ref().map(|_| self.new_label());
        let count = body.stmts.len();
        let done_state = count + usize::from(tail_label.is_some());
        self.out.push_str(&format!(
            "  br i1 {panicked}, label %{handler_label}, label %{body_entry}\n"
        ));
        self.out.push_str(&format!(
            "{body_entry}:\n  call void @saq_panic_push_frame(ptr {buffer})\n  br label %{dispatch}\n"
        ));
        let state = self.new_temp();
        self.out.push_str(&format!(
            "{dispatch}:\n  {state} = load i32, ptr {state_slot}\n  switch i32 {state}, label %{done} [\n"
        ));
        for (index, label) in stmt_labels.iter().enumerate() {
            self.out
                .push_str(&format!("    i32 {index}, label %{label}\n"));
        }
        if let Some(tail_label) = &tail_label {
            self.out
                .push_str(&format!("    i32 {count}, label %{tail_label}\n"));
        }
        self.out.push_str("  ]\n");

        let outer_depth = self.sync_catch_depth;
        self.sync_catch_depth += 1;
        for (index, stmt) in body.stmts.iter().enumerate() {
            self.out.push_str(&format!(
                "{}:\n  store i32 {}, ptr {state_slot}\n",
                stmt_labels[index],
                index + 1
            ));
            self.terminated = false;
            self.emit_stmt(stmt)?;
            if !self.terminated {
                self.out.push_str(&format!("  br label %{dispatch}\n"));
            }
        }
        if let (Some(tail), Some(tail_label)) = (&body.tail, &tail_label) {
            self.out.push_str(&format!(
                "{tail_label}:\n  store i32 {done_state}, ptr {state_slot}\n"
            ));
            self.terminated = false;
            let _ = self.gen_expr(tail)?;
            if !self.terminated {
                self.out.push_str(&format!("  br label %{done}\n"));
            }
        }
        self.sync_catch_depth = outer_depth;

        self.out.push_str(&format!(
            "{done}:\n  call void @saq_panic_pop_frame()\n  br label %{merge}\n"
        ));
        self.out.push_str(&format!(
            "{handler_label}:\n  call void @saq_panic_pop_frame()\n"
        ));
        if let Some((slot, _)) = self.locals.get(&param).cloned() {
            let message = self.new_temp();
            self.out.push_str(&format!(
                "  {message} = call ptr @saq_panic_message()\n  store ptr {message}, ptr {slot}\n"
            ));
        }
        self.terminated = false;
        let saved_target = self.catch_resume_target.clone();
        self.catch_resume_target = Some(resume_reentry.clone());
        let _ = self.emit_block_value(handler)?;
        self.catch_resume_target = saved_target;
        if !self.terminated {
            self.out.push_str(&format!("  br label %{merge}\n"));
        }
        self.out.push_str(&format!(
            "{resume_reentry}:\n  call void @saq_panic_push_frame(ptr {buffer})\n  br label %{dispatch}\n"
        ));
        self.out.push_str(&format!("{merge}:\n"));
        self.terminated = false;
        Ok(Value::unit())
    }

    fn emit_stmt(&mut self, stmt: &IrStmt) -> Result<(), CodegenError> {
        match stmt {
            IrStmt::Let { local, init, .. } => {
                if let Some(init) = init {
                    let value = self.gen_expr(init)?;
                    if value.ty != Ty::Unit {
                        if let Some((slot, ty)) = self.locals.get(local).cloned() {
                            let llvm_ty = self.llvm_ty(&ty)?;
                            self.out.push_str(&format!(
                                "  store {llvm_ty} {}, ptr {slot}\n",
                                value.operand
                            ));
                        }
                        if self.sync_drop_bits.contains_key(local) {
                            self.sync_set_flag(*local, true);
                        }
                    }
                }
            }
            IrStmt::Expr(expr) => {
                self.gen_expr(expr)?;
            }
            IrStmt::While { cond, body, .. } => self.emit_while(cond, body)?,
            IrStmt::Loop { body, .. } => self.emit_loop(body)?,
            IrStmt::For {
                local, iter, body, ..
            } => self.emit_for(*local, iter, body)?,
            IrStmt::Return(value) => {
                // A `return g()` where `g` returns `()` produces a Unit value
                // with an empty operand.  Emitting `ret i8 ` for it creates
                // invalid LLVM IR; Unit returns must become `ret void`.
                let result = match value {
                    Some(value) => {
                        let value = self.gen_expr(value)?;
                        (value.ty != Ty::Unit).then_some(value)
                    }
                    None => None,
                };
                self.emit_contract_result_store(result.as_ref())?;
                self.emit_active_ensures()?;
                self.close_process_scopes();
                self.emit_scope_cleanup(true)?;
                self.emit_sync_drops()?;
                self.emit_effect_pops(self.effect_depth);
                self.effect_depth = 0;
                self.out
                    .push_str(&self.catch_pop_code(self.total_catch_depth()));
                match result {
                    Some(value) => {
                        let ty = self.llvm_ty(&value.ty)?;
                        self.out
                            .push_str(&format!("  ret {ty} {}\n", value.operand));
                    }
                    None => self.out.push_str("  ret void\n"),
                }
                self.terminated = true;
            }
            IrStmt::Break => {
                let depth = self.loop_scope_depths.last().copied().unwrap_or(0);
                self.emit_sync_drops_to_depth(depth)?;
                self.emit_effect_pops_to_depth(
                    self.loop_effect_depths.last().copied().unwrap_or(0),
                );
                self.emit_scope_cleanup_to_depth(
                    self.loop_scope_stack_depths.last().copied().unwrap_or(0),
                    true,
                )?;
                if let Some((target, _)) = self.break_targets.last().cloned() {
                    self.out.push_str(&format!("  br label %{target}\n"));
                }
                self.terminated = true;
            }
            IrStmt::Continue => {
                let depth = self.loop_scope_depths.last().copied().unwrap_or(0);
                self.emit_sync_drops_to_depth(depth)?;
                self.emit_effect_pops_to_depth(
                    self.loop_effect_depths.last().copied().unwrap_or(0),
                );
                self.emit_scope_cleanup_to_depth(
                    self.loop_scope_stack_depths.last().copied().unwrap_or(0),
                    true,
                )?;
                if let Some((_, target)) = self.break_targets.last().cloned() {
                    self.out.push_str(&format!("  br label %{target}\n"));
                }
                self.terminated = true;
            }
        }
        Ok(())
    }

    fn emit_block_value(&mut self, block: &IrBlock) -> Result<Option<Value>, CodegenError> {
        let mut declared = Vec::new();
        for stmt in &block.stmts {
            if let IrStmt::Let { local, .. } = stmt {
                declared.push(*local);
            }
        }
        self.sync_block_scopes.push(declared.clone());
        for stmt in &block.stmts {
            if self.terminated {
                break;
            }
            let debug_start = self.out.len();
            let debug_line = self.next_statement_line();
            self.emit_stmt(stmt)?;
            self.attach_statement_debug(debug_start, debug_line);
        }

        if self.terminated {
            self.sync_block_scopes.pop();
            return Ok(None);
        }
        let tail = if let Some(tail) = &block.tail {
            Some(self.gen_expr(tail)?)
        } else {
            None
        };
        if !self.terminated {
            self.emit_sync_scope_drops(&declared)?;
        }
        self.sync_block_scopes.pop();
        Ok(tail)
    }

    fn emit_while(&mut self, cond: &IrExpr, body: &IrBlock) -> Result<(), CodegenError> {
        let cond_label = self.new_label();
        let body_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{cond_label}:\n"));
        let condition = self.gen_expr(cond)?;
        self.out.push_str(&format!(
            "  br i1 {}, label %{body_label}, label %{exit_label}\n",
            condition.operand
        ));
        self.out.push_str(&format!("{body_label}:\n"));
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), cond_label.clone()));
        let loop_depth = self.sync_block_scopes.len();
        self.loop_scope_depths.push(loop_depth);
        self.terminated = false;
        self.emit_block_value(body)?;
        self.loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out.push_str(&format!("  br label %{cond_label}\n"));
        }
        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn emit_loop(&mut self, body: &IrBlock) -> Result<(), CodegenError> {
        let body_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{body_label}\n"));
        self.out.push_str(&format!("{body_label}:\n"));
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), body_label.clone()));
        let loop_depth = self.sync_block_scopes.len();
        self.loop_scope_depths.push(loop_depth);
        self.terminated = false;
        self.emit_block_value(body)?;
        self.loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out.push_str(&format!("  br label %{body_label}\n"));
        }
        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn emit_for(
        &mut self,
        local: LocalId,
        iter: &IrExpr,
        body: &IrBlock,
    ) -> Result<(), CodegenError> {
        let value = self.gen_expr(iter)?;
        if let Ty::Generic(name, args) = &value.ty {
            if name == "Vec" && args.len() == 1 {
                return self.emit_for_vec(&value, &args[0], local, body);
            }
        }
        if let Ty::Ref { inner, .. } = &value.ty {
            if let Ty::Generic(name, args) = inner.as_ref() {
                if name == "Vec" && args.len() == 1 {
                    return self.emit_for_vec(&value, &args[0], local, body);
                }
            }
        }
        if let Some(element) = range_layout(self.program, &value.ty) {
            let range_ty = self.llvm_ty(&value.ty)?;
            let element_ty = self.llvm_ty(&element)?;
            let range_slot = self.new_temp();
            self.out.push_str(&format!(
                "  {range_slot} = alloca {range_ty}\n  store {range_ty} {}, ptr {range_slot}\n",
                value.operand
            ));
            let start_ptr = self.new_temp();
            let start = self.new_temp();
            let end_ptr = self.new_temp();
            let end = self.new_temp();
            let inclusive_ptr = self.new_temp();
            let inclusive = self.new_temp();
            self.out.push_str(&format!(
                "  {start_ptr} = getelementptr inbounds {range_ty}, ptr {range_slot}, i32 0, i32 0\n  {start} = load {element_ty}, ptr {start_ptr}\n  {end_ptr} = getelementptr inbounds {range_ty}, ptr {range_slot}, i32 0, i32 1\n  {end} = load {element_ty}, ptr {end_ptr}\n  {inclusive_ptr} = getelementptr inbounds {range_ty}, ptr {range_slot}, i32 0, i32 2\n  {inclusive} = load i1, ptr {inclusive_ptr}\n"
            ));
            let index_slot = self.new_temp();
            self.out.push_str(&format!(
                "  {index_slot} = alloca {element_ty}\n  store {element_ty} {start}, ptr {index_slot}\n"
            ));
            let cond_label = self.new_label();
            let body_label = self.new_label();
            let increment_label = self.new_label();
            let exit_label = self.new_label();
            self.out.push_str(&format!("  br label %{cond_label}\n"));
            self.out.push_str(&format!("{cond_label}:\n"));
            let index = self.new_temp();
            self.out.push_str(&format!(
                "  {index} = load {element_ty}, ptr {index_slot}\n"
            ));
            let exclusive = self.new_temp();
            self.out.push_str(&format!(
                "  {exclusive} = icmp slt {element_ty} {index}, {end}\n"
            ));
            let inclusive_cmp = self.new_temp();
            self.out.push_str(&format!(
                "  {inclusive_cmp} = icmp sle {element_ty} {index}, {end}\n"
            ));
            let condition = self.new_temp();
            self.out.push_str(&format!(
                "  {condition} = select i1 {inclusive}, i1 {inclusive_cmp}, i1 {exclusive}\n"
            ));
            self.out.push_str(&format!(
                "  br i1 {condition}, label %{body_label}, label %{exit_label}\n"
            ));
            self.out.push_str(&format!("{body_label}:\n"));
            if let Some((slot, _)) = self.locals.get(&local).cloned() {
                self.out
                    .push_str(&format!("  store {element_ty} {index}, ptr {slot}\n"));
            }
            self.sync_set_flag(local, true);
            self.push_loop_context();
            self.break_targets
                .push((exit_label.clone(), increment_label.clone()));
            let loop_depth = self.sync_block_scopes.len();
            self.loop_scope_depths.push(loop_depth);
            self.sync_block_scopes.push(vec![local]);
            self.terminated = false;
            self.emit_block_value(body)?;
            self.sync_block_scopes.pop();
            if !self.terminated {
                self.emit_sync_drop_local(local)?;
            }
            self.loop_scope_depths.pop();
            self.break_targets.pop();
            self.pop_loop_context();
            if !self.terminated {
                self.out
                    .push_str(&format!("  br label %{increment_label}\n"));
            }
            self.out.push_str(&format!("{increment_label}:\n"));
            self.terminated = false;
            let current = self.new_temp();
            self.out.push_str(&format!(
                "  {current} = load {element_ty}, ptr {index_slot}\n"
            ));
            let next = self.new_temp();
            self.out
                .push_str(&format!("  {next} = add {element_ty} {current}, 1\n"));
            self.out
                .push_str(&format!("  store {element_ty} {next}, ptr {index_slot}\n"));
            self.out.push_str(&format!("  br label %{cond_label}\n"));
            self.out.push_str(&format!("{exit_label}:\n"));
            self.terminated = false;
            return Ok(());
        }
        if let Some((element, len)) = slice_layout(self.program, &value.ty) {
            let slice_ty = self.llvm_ty(&value.ty)?;
            let slice_slot = self.new_temp();
            self.out.push_str(&format!(
                "  {slice_slot} = alloca {slice_ty}\n  store {slice_ty} {}, ptr {slice_slot}\n",
                value.operand
            ));
            let base_ptr_ptr = self.new_temp();
            let base_ptr = self.new_temp();
            let start_ptr = self.new_temp();
            let start = self.new_temp();
            let end_ptr = self.new_temp();
            let end = self.new_temp();
            self.out.push_str(&format!(
                "  {base_ptr_ptr} = getelementptr inbounds {slice_ty}, ptr {slice_slot}, i32 0, i32 0\n  {base_ptr} = load ptr, ptr {base_ptr_ptr}\n  {start_ptr} = getelementptr inbounds {slice_ty}, ptr {slice_slot}, i32 0, i32 1\n  {start} = load i64, ptr {start_ptr}\n  {end_ptr} = getelementptr inbounds {slice_ty}, ptr {slice_slot}, i32 0, i32 2\n  {end} = load i64, ptr {end_ptr}\n"
            ));
            let index_slot = self.new_temp();
            self.out.push_str(&format!(
                "  {index_slot} = alloca i64\n  store i64 {start}, ptr {index_slot}\n"
            ));
            let element_ty = self.llvm_ty(&element)?;
            let array_ty = match len {
                Some(len) => self.llvm_ty(&Ty::Array(Box::new(element.clone()), len))?,
                None => element_ty.clone(),
            };
            let data_ptr = if len.is_none() {
                let handle = self.new_temp();
                let data = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = load i64, ptr {base_ptr}\n  {data} = call i64 @saq_vec_data(i64 {handle})\n"
                ));
                let ptr = self.new_temp();
                self.out
                    .push_str(&format!("  {ptr} = inttoptr i64 {data} to ptr\n"));
                ptr
            } else {
                base_ptr.clone()
            };
            let cond_label = self.new_label();
            let body_label = self.new_label();
            let increment_label = self.new_label();
            let exit_label = self.new_label();
            self.out.push_str(&format!("  br label %{cond_label}\n"));
            self.out.push_str(&format!("{cond_label}:\n"));
            let index = self.new_temp();
            self.out
                .push_str(&format!("  {index} = load i64, ptr {index_slot}\n"));
            let condition = self.new_temp();
            self.out
                .push_str(&format!("  {condition} = icmp slt i64 {index}, {end}\n"));
            self.out.push_str(&format!(
                "  br i1 {condition}, label %{body_label}, label %{exit_label}\n"
            ));
            self.out.push_str(&format!("{body_label}:\n"));
            let item_ptr = self.new_temp();
            if len.is_some() {
                self.out.push_str(&format!(
                    "  {item_ptr} = getelementptr inbounds {array_ty}, ptr {data_ptr}, i64 0, i64 {index}\n"
                ));
            } else {
                self.out.push_str(&format!(
                    "  {item_ptr} = getelementptr inbounds {element_ty}, ptr {data_ptr}, i64 {index}\n"
                ));
            }
            let item = self.new_temp();
            self.out
                .push_str(&format!("  {item} = load {element_ty}, ptr {item_ptr}\n"));
            if let Some((slot, _)) = self.locals.get(&local).cloned() {
                self.out
                    .push_str(&format!("  store {element_ty} {item}, ptr {slot}\n"));
            }
            self.sync_set_flag(local, true);
            self.push_loop_context();
            self.break_targets
                .push((exit_label.clone(), increment_label.clone()));
            let loop_depth = self.sync_block_scopes.len();
            self.loop_scope_depths.push(loop_depth);
            self.sync_block_scopes.push(vec![local]);
            self.terminated = false;
            self.emit_block_value(body)?;
            self.sync_block_scopes.pop();
            if !self.terminated {
                self.emit_sync_drop_local(local)?;
            }
            self.loop_scope_depths.pop();
            self.break_targets.pop();
            self.pop_loop_context();
            if !self.terminated {
                self.out
                    .push_str(&format!("  br label %{increment_label}\n"));
            }
            self.out.push_str(&format!("{increment_label}:\n"));
            self.terminated = false;
            let current = self.new_temp();
            self.out
                .push_str(&format!("  {current} = load i64, ptr {index_slot}\n"));
            let next = self.new_temp();
            self.out
                .push_str(&format!("  {next} = add i64 {current}, 1\n"));
            self.out
                .push_str(&format!("  store i64 {next}, ptr {index_slot}\n"));
            self.out.push_str(&format!("  br label %{cond_label}\n"));
            self.out.push_str(&format!("{exit_label}:\n"));
            self.terminated = false;
            return Ok(());
        }
        let Ty::Array(element, len) = &value.ty else {
            return Err(CodegenError::Unsupported(
                "`for` over a non-array or Vec value".into(),
            ));
        };
        let array_ty = self.llvm_ty(&value.ty)?;
        let element_ty = self.llvm_ty(element.as_ref())?;
        let array_slot = self.new_temp();
        self.out.push_str(&format!(
            "  {array_slot} = alloca {array_ty}\n  store {array_ty} {}, ptr {array_slot}\n",
            value.operand
        ));
        let index_slot = self.new_temp();
        self.out.push_str(&format!(
            "  {index_slot} = alloca i64\n  store i64 0, ptr {index_slot}\n"
        ));

        let cond_label = self.new_label();
        let body_label = self.new_label();
        let increment_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{cond_label}\n"));

        self.out.push_str(&format!("{cond_label}:\n"));
        let index = self.new_temp();
        self.out
            .push_str(&format!("  {index} = load i64, ptr {index_slot}\n"));
        let condition = self.new_temp();
        self.out
            .push_str(&format!("  {condition} = icmp slt i64 {index}, {len}\n"));
        self.out.push_str(&format!(
            "  br i1 {condition}, label %{body_label}, label %{exit_label}\n"
        ));

        self.out.push_str(&format!("{body_label}:\n"));
        let item_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {item_ptr} = getelementptr inbounds {array_ty}, ptr {array_slot}, i64 0, i64 {index}\n"
        ));
        let item = self.new_temp();
        self.out
            .push_str(&format!("  {item} = load {element_ty}, ptr {item_ptr}\n"));
        if let Some((slot, _)) = self.locals.get(&local).cloned() {
            self.out
                .push_str(&format!("  store {element_ty} {item}, ptr {slot}\n"));
        }
        self.sync_set_flag(local, true);
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), increment_label.clone()));
        let loop_depth = self.sync_block_scopes.len();
        self.loop_scope_depths.push(loop_depth);
        self.sync_block_scopes.push(vec![local]);
        self.terminated = false;
        self.emit_block_value(body)?;
        self.sync_block_scopes.pop();
        if !self.terminated {
            self.emit_sync_drop_local(local)?;
        }
        self.loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out
                .push_str(&format!("  br label %{increment_label}\n"));
        }

        self.out.push_str(&format!("{increment_label}:\n"));
        self.terminated = false;
        let current = self.new_temp();
        self.out
            .push_str(&format!("  {current} = load i64, ptr {index_slot}\n"));
        let next = self.new_temp();
        self.out
            .push_str(&format!("  {next} = add i64 {current}, 1\n"));
        self.out
            .push_str(&format!("  store i64 {next}, ptr {index_slot}\n"));
        self.out.push_str(&format!("  br label %{cond_label}\n"));

        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn emit_for_vec(
        &mut self,
        value: &Value,
        element: &Ty,
        local: LocalId,
        body: &IrBlock,
    ) -> Result<(), CodegenError> {
        let (struct_ty, struct_slot) = match &value.ty {
            Ty::Ref { inner, .. } => (self.llvm_ty(inner)?, value.operand.clone()),
            _ => {
                let struct_ty = self.llvm_ty(&value.ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {struct_ty}\n  store {struct_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                (struct_ty, slot)
            }
        };
        let field = self.new_temp();
        self.out.push_str(&format!(
            "  {field} = getelementptr inbounds {struct_ty}, ptr {struct_slot}, i32 0, i32 0\n"
        ));
        let handle = self.new_temp();
        self.out
            .push_str(&format!("  {handle} = load i64, ptr {field}\n"));
        let len = self.new_temp();
        self.out
            .push_str(&format!("  {len} = call i64 @saq_vec_len(i64 {handle})\n"));
        let index_slot = self.new_temp();
        self.out.push_str(&format!(
            "  {index_slot} = alloca i64\n  store i64 0, ptr {index_slot}\n"
        ));
        let cond_label = self.new_label();
        let body_label = self.new_label();
        let increment_label = self.new_label();
        let exit_label = self.new_label();
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{cond_label}:\n"));
        let index = self.new_temp();
        self.out
            .push_str(&format!("  {index} = load i64, ptr {index_slot}\n"));
        let condition = self.new_temp();
        self.out
            .push_str(&format!("  {condition} = icmp slt i64 {index}, {len}\n"));
        self.out.push_str(&format!(
            "  br i1 {condition}, label %{body_label}, label %{exit_label}\n"
        ));
        self.out.push_str(&format!("{body_label}:\n"));
        let item_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {item_ptr} = call ptr @saq_vec_get_ptr(i64 {handle}, i64 {index})\n"
        ));
        let element_ty = self.llvm_ty(element)?;
        let item = self.new_temp();
        self.out
            .push_str(&format!("  {item} = load {element_ty}, ptr {item_ptr}\n"));
        if let Some((slot, _)) = self.locals.get(&local).cloned() {
            self.out
                .push_str(&format!("  store {element_ty} {item}, ptr {slot}\n"));
        }
        self.sync_set_flag(local, true);
        self.push_loop_context();
        self.break_targets
            .push((exit_label.clone(), increment_label.clone()));
        let loop_depth = self.sync_block_scopes.len();
        self.loop_scope_depths.push(loop_depth);
        self.sync_block_scopes.push(vec![local]);
        self.terminated = false;
        self.emit_block_value(body)?;
        self.sync_block_scopes.pop();
        if !self.terminated {
            self.emit_sync_drop_local(local)?;
        }
        self.loop_scope_depths.pop();
        self.break_targets.pop();
        self.pop_loop_context();
        if !self.terminated {
            self.out
                .push_str(&format!("  br label %{increment_label}\n"));
        }
        self.out.push_str(&format!("{increment_label}:\n"));
        self.terminated = false;
        let current = self.new_temp();
        self.out
            .push_str(&format!("  {current} = load i64, ptr {index_slot}\n"));
        let next = self.new_temp();
        self.out
            .push_str(&format!("  {next} = add i64 {current}, 1\n"));
        self.out
            .push_str(&format!("  store i64 {next}, ptr {index_slot}\n"));
        self.out.push_str(&format!("  br label %{cond_label}\n"));
        self.out.push_str(&format!("{exit_label}:\n"));
        self.terminated = false;
        Ok(())
    }

    fn gen_expr(&mut self, expr: &IrExpr) -> Result<Value, CodegenError> {
        match &expr.kind {
            IrExprKind::Unit => Ok(Value::unit()),
            IrExprKind::Int(value) => Ok(Value {
                operand: value.to_string(),
                ty: expr.ty.clone(),
            }),
            IrExprKind::Float(value) => Ok(Value {
                // LLVM hexadecimal floating constants are exact and avoid
                // decimal round-tripping/parser range differences between
                // `float` and `double`.  For an `f32` value, emit the exact
                // double representation of the already-rounded f32.
                operand: llvm_float_constant(*value, expr.ty == Ty::F32),
                ty: expr.ty.clone(),
            }),
            IrExprKind::Bool(value) => Ok(Value {
                operand: value.to_string(),
                ty: Ty::Bool,
            }),
            IrExprKind::Char(value) => Ok(Value {
                operand: (*value as u32).to_string(),
                ty: Ty::Char,
            }),
            IrExprKind::Str(value) => {
                let label = self.string_literal(value);
                Ok(Value {
                    operand: label,
                    ty: Ty::String,
                })
            }
            IrExprKind::Local(id) => {
                let (slot, ty) = self
                    .locals
                    .get(id)
                    .cloned()
                    .ok_or_else(|| CodegenError::Unsupported("unknown local".into()))?;
                let llvm_ty = self.llvm_ty(&ty)?;
                let temp = self.new_temp();
                self.out
                    .push_str(&format!("  {temp} = load {llvm_ty}, ptr {slot}\n"));
                self.sync_set_flag(*id, false);
                // Loading a droppable value by value is a move. Clearing the
                // ownership flag at runtime makes destruction path-sensitive:
                // a move on one branch does not suppress a drop on another.
                let drop_bit = self.active_drop_bits.get(id).copied();
                if let Some(bit) = drop_bit {
                    if let Some(flags) = self.active_drop_flags.clone() {
                        self.async_set_flag(&flags, bit, false);
                    }
                }
                Ok(Value { operand: temp, ty })
            }
            IrExprKind::GenericFunction { .. } => Err(CodegenError::Unsupported(
                "generic function value was not monomorphized".into(),
            )),
            IrExprKind::Function(name) => {
                let (module, ty, is_async) = if let Some(definition) = self.resolved.get(name) {
                    if !definition.generic_params.is_empty() {
                        return Err(CodegenError::Unsupported(
                            "generic function values are not supported".into(),
                        ));
                    }
                    (
                        definition.module.clone(),
                        expr.ty.clone(),
                        definition.is_async,
                    )
                } else if let Some(signature) = self.program.externals.get(name) {
                    if !signature.generic_params.is_empty() {
                        return Err(CodegenError::Unsupported(
                            "generic function values are not supported".into(),
                        ));
                    }
                    (
                        signature.module.clone(),
                        expr.ty.clone(),
                        signature.is_async,
                    )
                } else {
                    return Err(CodegenError::Unsupported(format!(
                        "unknown function value `{name}`"
                    )));
                };
                if is_async {
                    let wrapper = self.async_value_wrapper(&module, name, &ty)?;
                    return Ok(Value {
                        operand: format!("@{wrapper}"),
                        ty,
                    });
                }
                Ok(Value {
                    operand: format!("@{}", symbol(&module, name)),
                    ty,
                })
            }
            IrExprKind::Call {
                module,
                function,
                args,
                type_args,
            } => {
                if !type_args.is_empty() {
                    return Err(CodegenError::Unsupported(
                        "generic function monomorphization in codegen".into(),
                    ));
                }
                if let Some((base_module, base_name, ret_ty)) =
                    self.async_call_target(module, function)
                {
                    return self.gen_block_on_async(&base_module, &base_name, args, &ret_ty);
                }
                let mut values = args
                    .iter()
                    .map(|arg| self.gen_expr(arg))
                    .collect::<Result<Vec<_>, _>>()?;
                let variadic_signature = self
                    .program
                    .ffi_functions
                    .get(function)
                    .or_else(|| self.program.externals.get(function))
                    .filter(|signature| signature.variadic)
                    .cloned();
                if let Some(signature) = &variadic_signature {
                    for value in values.iter_mut().skip(signature.params.len()) {
                        *value = self.promote_vararg(value)?;
                    }
                }
                let operands = values
                    .iter()
                    .map(|value| self.typed_operand(value))
                    .collect::<Result<Vec<_>, _>>()?
                    .join(", ");
                let call_ret = self.llvm_ret_ty(&expr.ty)?;
                let call_ty = if let Some(signature) = &variadic_signature {
                    let fixed = signature
                        .params
                        .iter()
                        .map(ffi_llvm_ty)
                        .collect::<Result<Vec<_>, _>>()?
                        .join(", ");
                    format!("{call_ret} ({fixed}, ...)")
                } else {
                    call_ret
                };
                let symbol = symbol(module, function);
                if expr.ty == Ty::Unit {
                    self.out
                        .push_str(&format!("  call {call_ty} @{symbol}({operands})\n"));
                    Ok(Value::unit())
                } else {
                    let temp = self.new_temp();
                    self.out.push_str(&format!(
                        "  {temp} = call {call_ty} @{symbol}({operands})\n"
                    ));
                    Ok(Value {
                        operand: temp,
                        ty: expr.ty.clone(),
                    })
                }
            }
            IrExprKind::IndirectCall { callee, args } => {
                let callee_value = self.gen_expr(callee)?;
                let values = args
                    .iter()
                    .map(|arg| self.gen_expr(arg))
                    .collect::<Result<Vec<_>, _>>()?;
                let operands = values
                    .iter()
                    .map(|value| self.typed_operand(value))
                    .collect::<Result<Vec<_>, _>>()?
                    .join(", ");
                let ret_ty = self.llvm_ty(&expr.ty)?;
                if expr.ty == Ty::Unit {
                    self.out.push_str(&format!(
                        "  call void {}({operands})\n",
                        callee_value.operand
                    ));
                    Ok(Value::unit())
                } else {
                    let temp = self.new_temp();
                    self.out.push_str(&format!(
                        "  {temp} = call {ret_ty} {}({operands})\n",
                        callee_value.operand
                    ));
                    Ok(Value {
                        operand: temp,
                        ty: expr.ty.clone(),
                    })
                }
            }
            IrExprKind::DynamicCall {
                trait_name,
                method,
                receiver,
                args,
                ..
            } => self.gen_dynamic_call(trait_name, method, receiver, args, &expr.ty),
            IrExprKind::DynCoerce {
                expr: inner,
                traits,
            } => {
                let value = self.gen_expr(inner)?;
                // Upcasting a trait object to a subset of its traits keeps the
                // same data/vtable pair. The flattened vtable carries a header
                // for every original trait, so method lookup still finds the
                // selected trait without rebuilding the table.
                if dyn_traits(&inner.ty).is_some() {
                    return Ok(Value {
                        operand: value.operand,
                        ty: expr.ty.clone(),
                    });
                }
                let concrete = match &inner.ty {
                    Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => inner.as_ref(),
                    other => other,
                };
                let target: BTreeSet<String> = traits.iter().cloned().collect();
                let vtable = self.vtable_for(&target, concrete)?;
                let first = self.new_temp();
                self.out.push_str(&format!(
                    "  {first} = insertvalue {{ ptr, ptr }} undef, ptr {}, 0\n",
                    value.operand
                ));
                let second = self.new_temp();
                self.out.push_str(&format!(
                    "  {second} = insertvalue {{ ptr, ptr }} {first}, ptr {vtable}, 1\n"
                ));
                Ok(Value {
                    operand: second,
                    ty: expr.ty.clone(),
                })
            }
            IrExprKind::EffectCall {
                effect,
                method,
                args,
            } => self.gen_effect_call(effect, method, args, &expr.ty),
            IrExprKind::HandleEffect {
                effect,
                handler,
                body,
            } => self.gen_handle(effect, handler, body, &expr.ty),
            IrExprKind::Builtin { name, args } => self.gen_builtin(name, args, &expr.ty),
            IrExprKind::Binary { op, lhs, rhs } => match op {
                BinOp::And | BinOp::Or => self.gen_short_circuit(*op, lhs, rhs),
                _ => {
                    let lhs = self.gen_expr(lhs)?;
                    let rhs = self.gen_expr(rhs)?;
                    self.gen_binary(*op, &lhs, &rhs, &expr.ty)
                }
            },
            IrExprKind::Unary { op, expr: inner } => match op {
                UnOp::Ref | UnOp::RefMut => {
                    let place = self.gen_place(inner)?;
                    Ok(Value {
                        operand: place,
                        ty: expr.ty.clone(),
                    })
                }
                UnOp::Deref => {
                    let pointer = self.gen_expr(inner)?;
                    // The result type is already the pointee type.  Stripping
                    // one more reference here turns `&&T` dereferences into a
                    // scalar load from a pointer slot and emits invalid IR.
                    let ty = self.llvm_ty(&expr.ty)?;
                    let temp = self.new_temp();
                    self.out
                        .push_str(&format!("  {temp} = load {ty}, ptr {}\n", pointer.operand));
                    Ok(Value {
                        operand: temp,
                        ty: expr.ty.clone(),
                    })
                }
                _ => {
                    let value = self.gen_expr(inner)?;
                    self.gen_unary(*op, &value, &expr.ty)
                }
            },
            IrExprKind::Assign { target, value } => {
                let same_local = matches!(
                    (&target.kind, &value.kind),
                    (IrExprKind::Local(left), IrExprKind::Local(right)) if left == right
                );
                let target_local = match &target.kind {
                    IrExprKind::Local(id) => Some(*id),
                    _ => None,
                };
                let value = self.gen_expr(value)?;
                if let Some(id) = target_local {
                    if !same_local {
                        self.emit_sync_drop_local(id)?;
                    }
                }
                let place = self.gen_place(target)?;
                if !matches!(&target.kind, IrExprKind::Local(_))
                    && self.drop_plan(&target.ty).is_some()
                {
                    // Assigning to a field or through a dereference replaces an
                    // already-initialized value.  Run its destruction plan
                    // before overwriting it, otherwise the old Box/Vec/resource
                    // is leaked.
                    self.emit_drop_plan(&place, &target.ty, "null", "-1", 0)?;
                }
                let ty = self.llvm_ty(&value.ty)?;
                self.out
                    .push_str(&format!("  store {ty} {}, ptr {place}\n", value.operand));
                if let Some(id) = target_local {
                    self.sync_set_flag(id, true);
                }
                if let Some((name, pointer, type_args)) = self.invariant_place(target, &place)? {
                    self.emit_struct_invariants(&name, &pointer, &type_args)?;
                }
                Ok(Value::unit())
            }
            IrExprKind::Field { .. } | IrExprKind::Index { .. } => {
                let place = self.gen_place(expr)?;
                let ty = self.llvm_ty(&expr.ty)?;
                let temp = self.new_temp();
                self.out
                    .push_str(&format!("  {temp} = load {ty}, ptr {place}\n"));
                self.clear_moved_place(expr, &place)?;
                Ok(Value {
                    operand: temp,
                    ty: expr.ty.clone(),
                })
            }
            IrExprKind::Array(items) => {
                let Ty::Array(element, len) = &expr.ty else {
                    return Err(CodegenError::Unsupported(
                        "array literal without an array type".into(),
                    ));
                };
                let array_ty = self.llvm_ty(&expr.ty)?;
                let element_ty = self.llvm_ty(element.as_ref())?;
                let slot = self.new_temp();
                self.out
                    .push_str(&format!("  {slot} = alloca {array_ty}\n"));
                for (index, item) in items.iter().enumerate() {
                    let value = self.gen_expr(item)?;
                    let item_ptr = self.new_temp();
                    self.out.push_str(&format!(
                        "  {item_ptr} = getelementptr inbounds {array_ty}, ptr {slot}, i64 0, i64 {index}\n"
                    ));
                    self.out.push_str(&format!(
                        "  store {element_ty} {}, ptr {item_ptr}\n",
                        value.operand
                    ));
                }
                let temp = self.new_temp();
                self.out
                    .push_str(&format!("  {temp} = load {array_ty}, ptr {slot}\n"));
                let _ = len;
                Ok(Value {
                    operand: temp,
                    ty: expr.ty.clone(),
                })
            }
            IrExprKind::StructInit {
                name,
                type_args,
                fields,
            } => {
                let info =
                    self.program.structs.get(name).cloned().ok_or_else(|| {
                        CodegenError::Unsupported(format!("unknown struct `{name}`"))
                    })?;
                let instantiated = if info.generic_params.is_empty() {
                    info.fields.clone()
                } else {
                    instantiate_struct_fields(&info, type_args)?
                };
                let slot = self.new_temp();
                let struct_ty = self.llvm_ty(&expr.ty)?;
                self.out
                    .push_str(&format!("  {slot} = alloca {struct_ty}\n"));
                if name.starts_with("__slice_") && instantiated.len() == 3 {
                    let field_expr = |field: &str| {
                        fields
                            .iter()
                            .find(|(name, _)| name == field)
                            .map(|(_, value)| value)
                            .ok_or_else(|| {
                                CodegenError::Unsupported(format!("missing slice field `{field}`"))
                            })
                    };
                    let base_expr = field_expr("base")?;
                    let start_expr = field_expr("start")?;
                    let end_expr = field_expr("end")?;
                    let base_value = self.gen_expr(base_expr)?;
                    let start_value = self.gen_expr(start_expr)?;
                    let end_value = self.gen_expr(end_expr)?;
                    let start_bits = self.encode_i64(&start_value)?;
                    let end_bits = self.encode_i64(&end_value)?;
                    // Slice construction must not create a view past the
                    // backing storage; otherwise `getelementptr inbounds`
                    // through the slice is undefined behaviour even when the
                    // slice-relative index is in range.
                    let capacity = match &instantiated[0].ty {
                        Ty::Ref { inner, .. } => match inner.as_ref() {
                            Ty::Array(_, len) => len.to_string(),
                            Ty::Generic(vec, args) if vec == "Vec" && args.len() == 1 => {
                                let handle = self.new_temp();
                                let value = self.new_temp();
                                self.out.push_str(&format!(
                                    "  {handle} = load i64, ptr {}\n  {value} = call i64 @saq_vec_len(i64 {handle})\n",
                                    base_value.operand
                                ));
                                value
                            }
                            other => {
                                return Err(CodegenError::Unsupported(format!(
                                    "cannot slice `{}`",
                                    other.display()
                                )))
                            }
                        },
                        other => {
                            return Err(CodegenError::Unsupported(format!(
                                "cannot slice `{}`",
                                other.display()
                            )))
                        }
                    };
                    let ordered = self.new_temp();
                    let bounded = self.new_temp();
                    let ok = self.new_temp();
                    let continue_label = self.new_label();
                    let fail_label = self.new_label();
                    self.out.push_str(&format!(
                        "  {ordered} = icmp ule i64 {start_bits}, {end_bits}\n  {bounded} = icmp ule i64 {end_bits}, {capacity}\n  {ok} = and i1 {ordered}, {bounded}\n  br i1 {ok}, label %{continue_label}, label %{fail_label}\n{fail_label}:\n  call void @saq_bounds_fail(i64 {end_bits}, i64 {capacity})\n  unreachable\n{continue_label}:\n"
                    ));
                    self.terminated = false;
                    let base_ty = self.llvm_ty(&instantiated[0].ty)?;
                    let base_ptr = self.new_temp();
                    self.out.push_str(&format!(
                        "  {base_ptr} = getelementptr inbounds {struct_ty}, ptr {slot}, i32 0, i32 0\n  store {base_ty} {}, ptr {base_ptr}\n",
                        base_value.operand
                    ));
                    let start_ptr = self.new_temp();
                    self.out.push_str(&format!(
                        "  {start_ptr} = getelementptr inbounds {struct_ty}, ptr {slot}, i32 0, i32 1\n  store i64 {start_bits}, ptr {start_ptr}\n"
                    ));
                    let end_ptr = self.new_temp();
                    self.out.push_str(&format!(
                        "  {end_ptr} = getelementptr inbounds {struct_ty}, ptr {slot}, i32 0, i32 2\n  store i64 {end_bits}, ptr {end_ptr}\n"
                    ));
                    let temp = self.new_temp();
                    self.out
                        .push_str(&format!("  {temp} = load {struct_ty}, ptr {slot}\n"));
                    return Ok(Value {
                        operand: temp,
                        ty: expr.ty.clone(),
                    });
                }
                for field in &instantiated {
                    let Some((_, value)) = fields.iter().find(|(name, _)| name == &field.name)
                    else {
                        return Err(CodegenError::Unsupported(format!(
                            "missing field `{}`",
                            field.name
                        )));
                    };
                    let value = self.gen_expr(value)?;
                    let field_ty = self.llvm_ty(&field.ty)?;
                    let field_ptr = self.new_temp();
                    self.out.push_str(&format!(
                        "  {field_ptr} = getelementptr inbounds {struct_ty}, ptr {slot}, i32 0, i32 {}\n",
                        field.index
                    ));
                    self.out.push_str(&format!(
                        "  store {field_ty} {}, ptr {field_ptr}\n",
                        value.operand
                    ));
                }
                self.emit_struct_invariants(name, &slot, type_args)?;
                let temp = self.new_temp();
                self.out
                    .push_str(&format!("  {temp} = load {struct_ty}, ptr {slot}\n"));
                Ok(Value {
                    operand: temp,
                    ty: expr.ty.clone(),
                })
            }
            IrExprKind::EnumInit {
                enum_name,
                type_args,
                variant,
                fields,
            } => {
                let info = self
                    .program
                    .enums
                    .get(enum_name)
                    .ok_or_else(|| CodegenError::Unsupported("unknown enum".into()))?;
                let index = info
                    .variants
                    .iter()
                    .position(|candidate| candidate.name == *variant)
                    .ok_or_else(|| CodegenError::Unsupported("unknown variant".into()))?;
                let args: Vec<Ty> = match &expr.ty {
                    Ty::Generic(_, args) => args.clone(),
                    _ => type_args.clone(),
                };
                let (_, _, layouts) = enum_payload_layout(self.program, enum_name, &args)?;
                let offsets = layouts
                    .get(index)
                    .cloned()
                    .ok_or_else(|| CodegenError::Unsupported("unknown variant".into()))?;
                let enum_ty = self.llvm_ty(&expr.ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!("  {slot} = alloca {enum_ty}\n"));
                let tag_ptr = self.new_temp();
                self.out.push_str(&format!(
                    "  {tag_ptr} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 0\n"
                ));
                self.out
                    .push_str(&format!("  store i32 {index}, ptr {tag_ptr}\n"));
                let payload_ptr = self.new_temp();
                self.out.push_str(&format!(
                    "  {payload_ptr} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 2\n"
                ));
                for (field_index, field) in fields.iter().enumerate() {
                    let value = self.gen_expr(field)?;
                    let (_, offset) = offsets.get(field_index).cloned().ok_or_else(|| {
                        CodegenError::Unsupported("missing enum payload field".into())
                    })?;
                    let field_ty = self.llvm_ty(&value.ty)?;
                    let field_ptr = self.new_temp();
                    self.out.push_str(&format!(
                        "  {field_ptr} = getelementptr inbounds i8, ptr {payload_ptr}, i64 {offset}\n"
                    ));
                    self.out.push_str(&format!(
                        "  store {field_ty} {}, ptr {field_ptr}, align 1\n",
                        value.operand
                    ));
                }
                let temp = self.new_temp();
                self.out
                    .push_str(&format!("  {temp} = load {enum_ty}, ptr {slot}\n"));
                Ok(Value {
                    operand: temp,
                    ty: expr.ty.clone(),
                })
            }
            IrExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.gen_if(cond, then_block, else_branch.as_deref(), &expr.ty),
            IrExprKind::Match { scrutinee, arms } => self.gen_match(scrutinee, arms, &expr.ty),
            IrExprKind::Catch {
                body,
                param,
                handler,
                resumable,
                ..
            } => {
                if *resumable {
                    return self.gen_resumable_catch(body, *param, handler);
                }
                let result_ty = expr.ty.clone();
                let buffer = self.new_temp();
                self.out
                    .push_str(&format!("  {buffer} = alloca [512 x i8], align 16\n"));
                let status = self.new_temp();
                self.out
                    .push_str(&format!("  {status} = call i32 @setjmp(ptr {buffer})\n"));
                let is_zero = self.new_temp();
                self.out
                    .push_str(&format!("  {is_zero} = icmp eq i32 {status}, 0\n"));
                let body_label = self.new_label();
                let handler_label = self.new_label();
                let merge_label = self.new_label();
                let result_slot = if result_ty == Ty::Unit {
                    None
                } else {
                    let slot = self.new_temp();
                    let llvm_ty = self.llvm_ty(&result_ty)?;
                    self.out.push_str(&format!("  {slot} = alloca {llvm_ty}\n"));
                    Some((slot, llvm_ty))
                };
                self.out.push_str(&format!(
                    "  br i1 {is_zero}, label %{body_label}, label %{handler_label}\n"
                ));

                self.out.push_str(&format!("{body_label}:\n"));
                self.out.push_str(&format!(
                    "  call void @saq_panic_push_frame(ptr {buffer})\n"
                ));
                self.terminated = false;
                let outer_depth = self.sync_catch_depth;
                self.sync_catch_depth += 1;
                let body_value = self.emit_block_value(body)?;
                self.sync_catch_depth = outer_depth;
                if !self.terminated {
                    self.out.push_str("  call void @saq_panic_pop_frame()\n");
                    if let Some((slot, llvm_ty)) = &result_slot {
                        let value = body_value.unwrap_or_else(Value::unit);
                        self.out.push_str(&format!(
                            "  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                    }
                    self.out.push_str(&format!("  br label %{merge_label}\n"));
                }

                self.out.push_str(&format!("{handler_label}:\n"));
                self.out.push_str("  call void @saq_panic_pop_frame()\n");
                if let Some((slot, _)) = self.locals.get(param).cloned() {
                    let message = self.new_temp();
                    self.out.push_str(&format!(
                        "  {message} = call ptr @saq_panic_message()\n  store ptr {message}, ptr {slot}\n"
                    ));
                }
                self.terminated = false;
                self.sync_catch_depth = outer_depth;
                let handler_value = self.emit_block_value(handler)?;
                if !self.terminated {
                    if let Some((slot, llvm_ty)) = &result_slot {
                        let value = handler_value.unwrap_or_else(Value::unit);
                        self.out.push_str(&format!(
                            "  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                    }
                    self.out.push_str(&format!("  br label %{merge_label}\n"));
                }

                self.out.push_str(&format!("{merge_label}:\n"));
                self.terminated = false;
                if let Some((slot, llvm_ty)) = result_slot {
                    let result = self.new_temp();
                    self.out
                        .push_str(&format!("  {result} = load {llvm_ty}, ptr {slot}\n"));
                    Ok(Value {
                        operand: result,
                        ty: result_ty,
                    })
                } else {
                    Ok(Value::unit())
                }
            }
            IrExprKind::Block(block) => {
                let value = self.emit_block_value(block)?;
                Ok(value.unwrap_or_else(Value::unit))
            }
            IrExprKind::Scope { block } => {
                let scope = self.new_temp();
                self.out
                    .push_str(&format!("  {scope} = call ptr @saq_scope_begin()\n"));
                self.scope_stack.push(ScopeRef {
                    handle: scope.clone(),
                    state_slot: None,
                });
                let value = self.emit_block_value(block);
                self.scope_stack.pop();
                if !self.terminated {
                    self.out
                        .push_str(&format!("  call void @saq_scope_end(ptr {scope})\n"));
                }
                Ok(value?.unwrap_or_else(Value::unit))
            }
            IrExprKind::Process { block } => {
                let scope = self.new_temp();
                self.out.push_str(&format!(
                    "  {scope} = call ptr @saq_process_scope_begin()\n"
                ));
                self.process_scope_stack.push(scope.clone());
                let value = self.emit_block_value(block);
                if self.process_scope_stack.last() == Some(&scope) {
                    self.process_scope_stack.pop();
                    self.out.push_str(&format!(
                        "  call void @saq_process_scope_end(ptr {scope})\n"
                    ));
                }
                Ok(value?.unwrap_or_else(Value::unit))
            }
            IrExprKind::Cast { expr: inner } => self.gen_cast(inner, &expr.ty),
            // v0 executes async functions eagerly: an `await` on an already
            // evaluated call is the identity. The real task/state-machine
            // lowering is isolated behind the same typed node, so it can be
            // replaced without changing the frontend or the ABI plan.
            IrExprKind::SpawnTask { call, result_ty } => self.gen_spawn_task(call, result_ty),
            IrExprKind::CancelTask { task } => {
                let handle = self.gen_expr(task)?;
                self.out.push_str(&format!(
                    "  call void @saq_task_destroy(ptr {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            IrExprKind::Resume { value } => {
                if let Some(target) = self.catch_resume_target.clone() {
                    self.out.push_str(&format!("  br label %{target}\n"));
                    self.terminated = true;
                    return Ok(Value::unit());
                }
                let value = self.gen_expr(value)?;
                let bits = if value.ty == Ty::Unit {
                    "0".to_string()
                } else {
                    self.encode_i64(&value)?
                };
                let result = self.new_temp();
                self.out
                    .push_str(&format!("  {result} = call i64 @saq_resume(i64 {bits})\n"));
                if expr.ty == Ty::Unit {
                    Ok(Value::unit())
                } else {
                    let decoded = self.decode_i64(&result, &expr.ty)?;
                    Ok(Value {
                        operand: decoded,
                        ty: expr.ty.clone(),
                    })
                }
            }
            IrExprKind::Await { expr: inner } => {
                if matches!(inner.ty, Ty::Task(_)) {
                    self.gen_join_task(inner, &expr.ty)
                } else {
                    self.gen_expr(inner)
                }
            }
            IrExprKind::Try {
                expr: inner,
                converter,
            } => self.gen_try(inner, &expr.ty, converter.as_ref()),
            IrExprKind::Return(value) => {
                let result = match value {
                    Some(value) => {
                        let value = self.gen_expr(value)?;
                        (value.ty != Ty::Unit).then_some(value)
                    }
                    None => None,
                };
                self.emit_scope_cleanup(true)?;
                self.emit_sync_drops()?;
                self.emit_effect_pops(self.effect_depth);
                self.effect_depth = 0;
                self.out
                    .push_str(&self.catch_pop_code(self.total_catch_depth()));
                match result {
                    Some(value) => {
                        let ty = self.llvm_ty(&value.ty)?;
                        self.out
                            .push_str(&format!("  ret {ty} {}\n", value.operand));
                    }
                    None => self.out.push_str("  ret void\n"),
                }
                self.terminated = true;
                Ok(Value::unit())
            }
            IrExprKind::Break => {
                if let Some((target, _)) = self.break_targets.last().cloned() {
                    self.out.push_str(&self.loop_catch_pop_code());
                    self.emit_effect_pops_to_depth(
                        self.loop_effect_depths.last().copied().unwrap_or(0),
                    );
                    self.emit_scope_cleanup_to_depth(
                        self.loop_scope_stack_depths.last().copied().unwrap_or(0),
                        true,
                    )?;
                    self.out.push_str(&format!("  br label %{target}\n"));
                }
                self.terminated = true;
                Ok(Value::unit())
            }
            IrExprKind::Continue => {
                if let Some((_, target)) = self.break_targets.last().cloned() {
                    self.out.push_str(&self.loop_catch_pop_code());
                    self.emit_effect_pops_to_depth(
                        self.loop_effect_depths.last().copied().unwrap_or(0),
                    );
                    self.emit_scope_cleanup_to_depth(
                        self.loop_scope_stack_depths.last().copied().unwrap_or(0),
                        true,
                    )?;
                    self.out.push_str(&format!("  br label %{target}\n"));
                }
                self.terminated = true;
                Ok(Value::unit())
            }
            IrExprKind::Error => Err(CodegenError::Unsupported(
                "cannot generate code for an error node".into(),
            )),
        }
    }

    fn gen_if(
        &mut self,
        cond: &IrExpr,
        then_block: &IrBlock,
        else_branch: Option<&IrExpr>,
        ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let then_label = self.new_label();
        let else_label = self.new_label();
        let merge_label = self.new_label();
        let result_slot = if matches!(ty, Ty::Unit | Ty::Never) {
            None
        } else {
            let slot = self.new_temp();
            let llvm_ty = self.llvm_ty(ty)?;
            self.out.push_str(&format!("  {slot} = alloca {llvm_ty}\n"));
            Some((slot, llvm_ty))
        };

        let condition = self.gen_expr(cond)?;
        self.out.push_str(&format!(
            "  br i1 {}, label %{then_label}, label %{else_label}\n",
            condition.operand
        ));
        self.out.push_str(&format!("{then_label}:\n"));
        self.terminated = false;
        let then_value = self.emit_block_value(then_block)?;
        if !self.terminated {
            if let (Some((slot, llvm_ty)), Some(value)) = (&result_slot, then_value) {
                self.out.push_str(&format!(
                    "  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
            }
            self.out.push_str(&format!("  br label %{merge_label}\n"));
        }

        self.out.push_str(&format!("{else_label}:\n"));
        self.terminated = false;
        if let Some(else_branch) = else_branch {
            let else_value = self.gen_expr(else_branch)?;
            if !self.terminated {
                if let (Some((slot, llvm_ty)), Some(value)) = (&result_slot, Some(else_value)) {
                    self.out.push_str(&format!(
                        "  store {llvm_ty} {}, ptr {slot}\n",
                        value.operand
                    ));
                }
                self.out.push_str(&format!("  br label %{merge_label}\n"));
            }
        } else {
            self.out.push_str(&format!("  br label %{merge_label}\n"));
        }

        self.out.push_str(&format!("{merge_label}:\n"));
        self.terminated = false;
        if let Some((slot, llvm_ty)) = result_slot {
            let temp = self.new_temp();
            self.out
                .push_str(&format!("  {temp} = load {llvm_ty}, ptr {slot}\n"));
            Ok(Value {
                operand: temp,
                ty: ty.clone(),
            })
        } else {
            Ok(Value::unit())
        }
    }

    fn gen_match(
        &mut self,
        scrutinee: &IrExpr,
        arms: &[IrArm],
        ty: &Ty,
    ) -> Result<Value, CodegenError> {
        if arms.is_empty() {
            return Ok(Value::unit());
        }
        let mut scrutinee_value = self.gen_expr(scrutinee)?;
        let mut borrow_bindings = false;
        if let Ty::Ref { inner, .. } = &scrutinee_value.ty {
            borrow_bindings = true;
            let loaded = self.new_temp();
            let inner_llvm = self.llvm_ty(inner)?;
            self.out.push_str(&format!(
                "  {loaded} = load {inner_llvm}, ptr {}\n",
                scrutinee_value.operand
            ));
            scrutinee_value = Value {
                operand: loaded,
                ty: (**inner).clone(),
            };
        }
        let scrutinee_ty = self.llvm_ty(&scrutinee_value.ty)?;
        let scrutinee_slot = self.new_temp();
        self.out.push_str(&format!(
            "  {scrutinee_slot} = alloca {scrutinee_ty}\n  store {scrutinee_ty} {}, ptr {scrutinee_slot}\n",
            scrutinee_value.operand
        ));
        let result_slot = if matches!(ty, Ty::Unit | Ty::Never) {
            None
        } else {
            let slot = self.new_temp();
            let llvm_ty = self.llvm_ty(ty)?;
            // Exhaustiveness checking should make a fall-through impossible,
            // but zero-initialising the result slot turns any remaining
            // checker gap into a defined value instead of an uninitialized
            // `load` (which is UB and lets the optimizer invent results).
            self.out.push_str(&format!(
                "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} zeroinitializer, ptr {slot}\n"
            ));
            Some((slot, llvm_ty))
        };
        let merge_label = self.new_label();
        let mut arm_labels = Vec::new();
        let mut test_labels = Vec::new();
        for _ in arms {
            arm_labels.push(self.new_label());
            test_labels.push(self.new_label());
        }

        let mut catch_all = false;
        for (index, arm) in arms.iter().enumerate() {
            if catch_all {
                break;
            }
            let next_label = test_labels
                .get(index + 1)
                .cloned()
                .unwrap_or_else(|| merge_label.clone());
            if index > 0 {
                self.out.push_str(&format!("{}:\n", test_labels[index]));
                self.terminated = false;
            }
            let mut unbound = Vec::new();
            self.emit_pattern_check(
                &arm.pattern,
                &scrutinee_slot,
                &scrutinee_value.ty,
                &arm_labels[index],
                &next_label,
                !borrow_bindings,
                &mut unbound,
                arm.guard.is_some(),
            )?;
            self.out.push_str(&format!("{}:\n", arm_labels[index]));
            self.terminated = false;
            let mut bindings = std::collections::BTreeSet::new();
            ir_declared_pattern(&arm.pattern, &mut bindings);
            let bindings = bindings.into_iter().collect::<Vec<_>>();
            self.sync_block_scopes.push(bindings.clone());
            if let Some(guard) = &arm.guard {
                let guard_value = self.gen_expr(guard)?;
                let guard_body = self.new_label();
                let guard_fail = self.new_label();
                self.out.push_str(&format!(
                    "  br i1 {}, label %{guard_body}, label %{guard_fail}\n{guard_fail}:\n",
                    guard_value.operand
                ));
                self.clear_pattern_bindings(&bindings);
                self.out
                    .push_str(&format!("  br label %{next_label}\n{guard_body}:\n"));
                self.terminated = false;
            }
            for (place, ty) in &unbound {
                if self.drop_plan(ty).is_some() {
                    self.emit_drop_plan(place, ty, "null", "-1", 0)?;
                }
            }
            let value = self.gen_expr(&arm.body)?;
            if !self.terminated {
                if let (Some((slot, llvm_ty)), Some(value)) = (&result_slot, Some(value)) {
                    if value.ty != Ty::Unit {
                        self.out.push_str(&format!(
                            "  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                    }
                }
                self.emit_sync_scope_drops(&bindings)?;
                self.out.push_str(&format!("  br label %{merge_label}\n"));
            }
            self.sync_block_scopes.pop();
            catch_all = matches!(arm.pattern, IrPattern::Wildcard | IrPattern::Binding(_))
                && arm.guard.is_none();
        }

        self.out.push_str(&format!("{merge_label}:\n"));
        self.terminated = false;
        if let Some((slot, llvm_ty)) = result_slot {
            let temp = self.new_temp();
            self.out
                .push_str(&format!("  {temp} = load {llvm_ty}, ptr {slot}\n"));
            Ok(Value {
                operand: temp,
                ty: ty.clone(),
            })
        } else {
            Ok(Value::unit())
        }
    }

    fn gen_try(
        &mut self,
        inner: &IrExpr,
        result_ty: &Ty,
        converter: Option<&(String, String)>,
    ) -> Result<Value, CodegenError> {
        let value = self.gen_expr(inner)?;
        let Some((enum_name, enum_args)) = enum_parts(&value.ty) else {
            return Err(CodegenError::Unsupported(
                "`?` on a non-enum expression".into(),
            ));
        };
        let info = self
            .program
            .enums
            .get(&enum_name)
            .ok_or_else(|| CodegenError::Unsupported("unknown enum".into()))?;
        let variants = if info.generic_params.is_empty() {
            info.variants.clone()
        } else {
            instantiate_enum_variants(info, &enum_args)?
        };
        let success = if variants.iter().any(|variant| variant.name == "Ok") {
            "Ok"
        } else if variants.iter().any(|variant| variant.name == "Some") {
            "Some"
        } else {
            return Err(CodegenError::Unsupported(
                "`?` requires an `Ok` or `Some` variant".into(),
            ));
        };
        let ok_index = variants
            .iter()
            .position(|variant| variant.name == success)
            .ok_or_else(|| CodegenError::Unsupported("`?` success variant missing".into()))?;
        let ok_ty = variants
            .get(ok_index)
            .and_then(|variant| variant.fields.first())
            .cloned()
            .unwrap_or(Ty::Unit);
        if variants
            .iter()
            .all(|variant| variant.name != "Err" && variant.name != "None")
        {
            return Err(CodegenError::Unsupported(
                "`?` requires an `Err` or `None` variant".into(),
            ));
        }
        let expected_ret = self
            .current_ret
            .clone()
            .ok_or_else(|| CodegenError::Unsupported("`?` outside a function".into()))?;
        if expected_ret != value.ty && converter.is_none() {
            return Err(CodegenError::Unsupported(
                "`?` return type does not match the function".into(),
            ));
        }
        let inner_layouts = enum_payload_layout(self.program, &enum_name, &enum_args)?.2;

        let enum_ty = self.llvm_ty(&value.ty)?;
        let slot = self.new_temp();
        self.out.push_str(&format!(
            "  {slot} = alloca {enum_ty}\n  store {enum_ty} {}, ptr {slot}\n",
            value.operand
        ));
        let tag_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {tag_ptr} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 0\n"
        ));
        let tag = self.new_temp();
        self.out
            .push_str(&format!("  {tag} = load i32, ptr {tag_ptr}\n"));

        let ok_label = self.new_label();
        let err_label = self.new_label();
        let merge_label = self.new_label();
        let result_slot = if *result_ty == Ty::Unit {
            None
        } else {
            let result_slot = self.new_temp();
            let result_llvm_ty = self.llvm_ty(result_ty)?;
            self.out
                .push_str(&format!("  {result_slot} = alloca {result_llvm_ty}\n"));
            Some((result_slot, result_llvm_ty))
        };
        let is_ok = self.new_temp();
        self.out
            .push_str(&format!("  {is_ok} = icmp eq i32 {tag}, {ok_index}\n"));
        self.out.push_str(&format!(
            "  br i1 {is_ok}, label %{ok_label}, label %{err_label}\n"
        ));

        self.out.push_str(&format!("{ok_label}:\n"));
        self.terminated = false;
        if let Some((result_slot, result_llvm_ty)) = &result_slot {
            let (_, _, layouts) = enum_payload_layout(self.program, &enum_name, &enum_args)?;
            let offset = layouts
                .get(ok_index)
                .and_then(|layout| layout.first())
                .map(|(_, offset)| *offset)
                .unwrap_or(0);
            let payload_base = self.new_temp();
            self.out.push_str(&format!(
                "  {payload_base} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 2\n"
            ));
            let payload_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {payload_ptr} = getelementptr inbounds i8, ptr {payload_base}, i64 {offset}\n"
            ));
            let ok_llvm_ty = self.llvm_ty(&ok_ty)?;
            let converted = self.new_temp();
            self.out.push_str(&format!(
                "  {converted} = load {ok_llvm_ty}, ptr {payload_ptr}, align 1\n"
            ));
            self.out.push_str(&format!(
                "  store {result_llvm_ty} {converted}, ptr {result_slot}\n"
            ));
        }
        self.out.push_str(&format!("  br label %{merge_label}\n"));

        self.out.push_str(&format!("{err_label}:\n"));
        if let Some((module, name)) = converter {
            let err_index = variants
                .iter()
                .position(|variant| variant.name == "Err")
                .ok_or_else(|| CodegenError::Unsupported("`?` requires an `Err` variant".into()))?;
            let inner_err_ty = variants
                .get(err_index)
                .and_then(|variant| variant.fields.first())
                .cloned()
                .ok_or_else(|| CodegenError::Unsupported("`?` Err payload missing".into()))?;
            let inner_err_llvm = self.llvm_ty(&inner_err_ty)?;
            let inner_offset = inner_layouts
                .get(err_index)
                .and_then(|layout| layout.first())
                .map(|(_, offset)| *offset)
                .unwrap_or(0);
            let inner_payload_base = self.new_temp();
            self.out.push_str(&format!(
                "  {inner_payload_base} = getelementptr inbounds {enum_ty}, ptr {slot}, i32 0, i32 2\n"
            ));
            let inner_payload_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {inner_payload_ptr} = getelementptr inbounds i8, ptr {inner_payload_base}, i64 {inner_offset}\n"
            ));
            let inner_error = self.new_temp();
            self.out.push_str(&format!(
                "  {inner_error} = load {inner_err_llvm}, ptr {inner_payload_ptr}, align 1\n"
            ));

            let (outer_name, outer_args) = enum_parts(&expected_ret).ok_or_else(|| {
                CodegenError::Unsupported("`?` converted return type must be an enum".into())
            })?;
            let outer_info = self
                .program
                .enums
                .get(&outer_name)
                .ok_or_else(|| CodegenError::Unsupported("unknown converted enum".into()))?;
            let outer_variants = if outer_info.generic_params.is_empty() {
                outer_info.variants.clone()
            } else {
                instantiate_enum_variants(outer_info, &outer_args)?
            };
            let outer_err_index = outer_variants
                .iter()
                .position(|variant| variant.name == "Err")
                .ok_or_else(|| CodegenError::Unsupported("converted enum needs Err".into()))?;
            let outer_err_ty = outer_variants
                .get(outer_err_index)
                .and_then(|variant| variant.fields.first())
                .cloned()
                .ok_or_else(|| CodegenError::Unsupported("converted Err payload missing".into()))?;
            let outer_err_llvm = self.llvm_ty(&outer_err_ty)?;
            let converter_symbol = symbol(module, name);
            let converted = self.new_temp();
            self.out.push_str(&format!(
                "  {converted} = call {outer_err_llvm} @{converter_symbol}({inner_err_llvm} {inner_error})\n"
            ));
            let outer_enum_ty = self.llvm_ty(&expected_ret)?;
            let (_, _, outer_layouts) =
                enum_payload_layout(self.program, &outer_name, &outer_args)?;
            let outer_offset = outer_layouts
                .get(outer_err_index)
                .and_then(|layout| layout.first())
                .map(|(_, offset)| *offset)
                .unwrap_or(0);
            let outer_slot = self.new_temp();
            self.out
                .push_str(&format!("  {outer_slot} = alloca {outer_enum_ty}\n"));
            let outer_tag_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_tag_ptr} = getelementptr inbounds {outer_enum_ty}, ptr {outer_slot}, i32 0, i32 0\n  store i32 {outer_err_index}, ptr {outer_tag_ptr}\n"
            ));
            let outer_payload_base = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_payload_base} = getelementptr inbounds {outer_enum_ty}, ptr {outer_slot}, i32 0, i32 2\n"
            ));
            let outer_payload_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_payload_ptr} = getelementptr inbounds i8, ptr {outer_payload_base}, i64 {outer_offset}\n  store {outer_err_llvm} {converted}, ptr {outer_payload_ptr}, align 1\n"
            ));
            let outer_value = self.new_temp();
            self.out.push_str(&format!(
                "  {outer_value} = load {outer_enum_ty}, ptr {outer_slot}\n"
            ));
            self.emit_scope_calls_for_current_stack(true);
            self.emit_sync_drops()?;
            self.emit_effect_pops(self.effect_depth);
            self.out
                .push_str(&self.catch_pop_code(self.total_catch_depth()));
            self.out
                .push_str(&format!("  ret {outer_enum_ty} {outer_value}\n"));
        } else {
            let err_value = self.new_temp();
            self.out
                .push_str(&format!("  {err_value} = load {enum_ty}, ptr {slot}\n"));
            self.emit_scope_calls_for_current_stack(true);
            self.emit_sync_drops()?;
            self.emit_effect_pops(self.effect_depth);
            self.out
                .push_str(&self.catch_pop_code(self.total_catch_depth()));
            self.out.push_str(&format!("  ret {enum_ty} {err_value}\n"));
        }
        self.terminated = true;

        self.out.push_str(&format!("{merge_label}:\n"));
        self.terminated = false;
        if let Some((result_slot, result_llvm_ty)) = result_slot {
            let result = self.new_temp();
            self.out.push_str(&format!(
                "  {result} = load {result_llvm_ty}, ptr {result_slot}\n"
            ));
            Ok(Value {
                operand: result,
                ty: result_ty.clone(),
            })
        } else {
            Ok(Value::unit())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_pattern_check(
        &mut self,
        pattern: &IrPattern,
        place: &str,
        ty: &Ty,
        success: &str,
        failure: &str,
        own_bindings: bool,
        unbound: &mut Vec<(String, Ty)>,
        defer_unbound: bool,
    ) -> Result<(), CodegenError> {
        match pattern {
            IrPattern::Wildcard => {
                if own_bindings && self.drop_plan(ty).is_some() {
                    unbound.push((place.to_string(), ty.clone()));
                }
                self.out.push_str(&format!("  br label %{success}\n"));
            }
            IrPattern::Binding(local) => {
                if let Some((slot, local_ty)) = self.locals.get(local).cloned() {
                    let llvm_ty = self.llvm_ty(&local_ty)?;
                    let value = self.new_temp();
                    self.out
                        .push_str(&format!("  {value} = load {llvm_ty}, ptr {place}\n"));
                    self.out
                        .push_str(&format!("  store {llvm_ty} {value}, ptr {slot}\n"));
                    if own_bindings {
                        self.mark_pattern_binding(*local);
                    }
                }
                self.out.push_str(&format!("  br label %{success}\n"));
            }
            IrPattern::Int(value) => {
                let llvm_ty = self.llvm_ty(ty)?;
                let loaded = self.new_temp();
                self.out
                    .push_str(&format!("  {loaded} = load {llvm_ty}, ptr {place}\n"));
                let condition = self.new_temp();
                self.out.push_str(&format!(
                    "  {condition} = icmp eq {llvm_ty} {loaded}, {value}\n"
                ));
                self.out.push_str(&format!(
                    "  br i1 {condition}, label %{success}, label %{failure}\n"
                ));
            }
            IrPattern::Bool(value) => {
                let loaded = self.new_temp();
                self.out
                    .push_str(&format!("  {loaded} = load i1, ptr {place}\n"));
                let condition = self.new_temp();
                self.out
                    .push_str(&format!("  {condition} = icmp eq i1 {loaded}, {value}\n"));
                self.out.push_str(&format!(
                    "  br i1 {condition}, label %{success}, label %{failure}\n"
                ));
            }
            IrPattern::EnumVariant {
                variant, fields, ..
            } => {
                let Some((enum_name, enum_args)) = enum_parts(ty) else {
                    return Err(CodegenError::Unsupported(
                        "enum pattern on a non-enum value".into(),
                    ));
                };
                let info = self
                    .program
                    .enums
                    .get(&enum_name)
                    .ok_or_else(|| CodegenError::Unsupported("unknown enum".into()))?;
                let index = info
                    .variants
                    .iter()
                    .position(|candidate| candidate.name == *variant)
                    .ok_or_else(|| CodegenError::Unsupported("unknown variant".into()))?;
                let enum_ty = self.llvm_ty(ty)?;
                let tag_ptr = self.new_temp();
                self.out.push_str(&format!(
                    "  {tag_ptr} = getelementptr inbounds {enum_ty}, ptr {place}, i32 0, i32 0\n"
                ));
                let tag = self.new_temp();
                self.out
                    .push_str(&format!("  {tag} = load i32, ptr {tag_ptr}\n"));
                let condition = self.new_temp();
                self.out
                    .push_str(&format!("  {condition} = icmp eq i32 {tag}, {index}\n"));
                let matched = self.new_label();
                self.out.push_str(&format!(
                    "  br i1 {condition}, label %{matched}, label %{failure}\n{matched}:\n"
                ));
                self.terminated = false;
                let (_, _, layouts) = enum_payload_layout(self.program, &enum_name, &enum_args)?;
                let offsets = layouts.get(index).cloned().unwrap_or_default();
                let payload_base = self.new_temp();
                self.out.push_str(&format!(
                    "  {payload_base} = getelementptr inbounds {enum_ty}, ptr {place}, i32 0, i32 2\n"
                ));
                let mut checks = Vec::new();
                for (field_index, field_pattern) in fields.iter().enumerate() {
                    let Some((field_ty, offset)) = offsets.get(field_index) else {
                        continue;
                    };
                    checks.push((field_pattern, field_ty.clone(), *offset));
                }
                for (field_index, (field_ty, offset)) in
                    offsets.iter().enumerate().skip(fields.len())
                {
                    let _ = field_index;
                    let field_ptr = self.new_temp();
                    self.out.push_str(&format!(
                        "  {field_ptr} = getelementptr inbounds i8, ptr {payload_base}, i64 {offset}\n"
                    ));
                    unbound.push((field_ptr, field_ty.clone()));
                }
                self.emit_nested_pattern_checks(
                    &checks,
                    &payload_base,
                    success,
                    failure,
                    own_bindings,
                    unbound,
                    defer_unbound,
                )?;
            }
            IrPattern::Struct { name, fields } => {
                let info =
                    self.program.structs.get(name).cloned().ok_or_else(|| {
                        CodegenError::Unsupported(format!("unknown struct `{name}`"))
                    })?;
                let args = match ty {
                    Ty::Generic(generic, args) if generic == name => args.clone(),
                    _ => Vec::new(),
                };
                let field_defs = if info.generic_params.is_empty() {
                    info.fields.clone()
                } else {
                    instantiate_struct_fields(&info, &args)?
                };
                let (_, _, offsets) = struct_layout(self.program, name, &args)?;
                let struct_ty = self.llvm_ty(ty)?;
                let mut checks = Vec::new();
                for (index, field) in field_defs.iter().enumerate() {
                    let Some((_, pattern)) = fields
                        .iter()
                        .find(|(field_name, _)| field_name == &field.name)
                    else {
                        if own_bindings && self.drop_plan(&field.ty).is_some() {
                            let field_ptr = self.new_temp();
                            self.out.push_str(&format!(
                                "  {field_ptr} = getelementptr inbounds {struct_ty}, ptr {place}, i32 0, i32 {index}\n"
                            ));
                            unbound.push((field_ptr, field.ty.clone()));
                        }
                        continue;
                    };
                    let offset = offsets.get(index).copied().unwrap_or(0);
                    checks.push((pattern, field.ty.clone(), offset));
                }
                self.emit_nested_pattern_checks(
                    &checks,
                    place,
                    success,
                    failure,
                    own_bindings,
                    unbound,
                    defer_unbound,
                )?;
            }
            IrPattern::Or(alternatives) => {
                if alternatives.is_empty() {
                    self.out.push_str(&format!("  br label %{failure}\n"));
                    return Ok(());
                }
                for (index, alternative) in alternatives.iter().enumerate() {
                    let next = if index + 1 < alternatives.len() {
                        Some(self.new_label())
                    } else {
                        None
                    };
                    let target = next.clone().unwrap_or_else(|| failure.to_string());
                    let alternative_success = self.new_label();
                    let mut alternative_unbound = Vec::new();
                    self.emit_pattern_check(
                        alternative,
                        place,
                        ty,
                        &alternative_success,
                        &target,
                        own_bindings,
                        &mut alternative_unbound,
                        defer_unbound,
                    )?;
                    if defer_unbound && !alternative_unbound.is_empty() {
                        return Err(CodegenError::Unsupported(
                            "or-pattern with a guard cannot ignore droppable fields".into(),
                        ));
                    }
                    self.out.push_str(&format!("{alternative_success}:\n"));
                    self.terminated = false;
                    if !defer_unbound {
                        for (field_place, field_ty) in &alternative_unbound {
                            if self.drop_plan(field_ty).is_some() {
                                self.emit_drop_plan(field_place, field_ty, "null", "-1", 0)?;
                            }
                        }
                    }
                    self.out.push_str(&format!("  br label %{success}\n"));
                    if let Some(next) = next {
                        self.out.push_str(&format!("{next}:\n"));
                        self.terminated = false;
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_nested_pattern_checks(
        &mut self,
        checks: &[(&IrPattern, Ty, usize)],
        base: &str,
        success: &str,
        failure: &str,
        own_bindings: bool,
        unbound: &mut Vec<(String, Ty)>,
        defer_unbound: bool,
    ) -> Result<(), CodegenError> {
        if checks.is_empty() {
            self.out.push_str(&format!("  br label %{success}\n"));
            return Ok(());
        }
        for (index, (pattern, field_ty, offset)) in checks.iter().enumerate() {
            let next = if index + 1 < checks.len() {
                Some(self.new_label())
            } else {
                None
            };
            let field_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {field_ptr} = getelementptr inbounds i8, ptr {base}, i64 {offset}\n"
            ));
            let step = next.clone().unwrap_or_else(|| success.to_string());
            self.emit_pattern_check(
                pattern,
                &field_ptr,
                field_ty,
                &step,
                failure,
                own_bindings,
                unbound,
                defer_unbound,
            )?;
            if let Some(next) = next {
                self.out.push_str(&format!("{next}:\n"));
                self.terminated = false;
            }
        }
        Ok(())
    }

    fn encode_i64(&mut self, value: &Value) -> Result<String, CodegenError> {
        let temp = self.new_temp();
        match &value.ty {
            Ty::I64 | Ty::U64 | Ty::Usize | Ty::Isize => Ok(value.operand.clone()),
            Ty::I128 | Ty::U128 => {
                self.out.push_str(&format!(
                    "  {temp} = trunc {} {} to i64\n",
                    self.llvm_ty(&value.ty)?,
                    value.operand
                ));
                Ok(temp)
            }
            Ty::I8 | Ty::U8 => {
                self.out
                    .push_str(&format!("  {temp} = zext i8 {} to i64\n", value.operand));
                Ok(temp)
            }
            Ty::I16 | Ty::U16 => {
                self.out
                    .push_str(&format!("  {temp} = zext i16 {} to i64\n", value.operand));
                Ok(temp)
            }
            Ty::I32 | Ty::U32 | Ty::Char => {
                self.out
                    .push_str(&format!("  {temp} = zext i32 {} to i64\n", value.operand));
                Ok(temp)
            }
            Ty::Bool => {
                self.out
                    .push_str(&format!("  {temp} = zext i1 {} to i64\n", value.operand));
                Ok(temp)
            }
            Ty::F64 => {
                self.out.push_str(&format!(
                    "  {temp} = bitcast double {} to i64\n",
                    value.operand
                ));
                Ok(temp)
            }
            Ty::F32 => {
                let bits = self.new_temp();
                self.out.push_str(&format!(
                    "  {bits} = bitcast float {} to i32\n",
                    value.operand
                ));
                self.out
                    .push_str(&format!("  {temp} = zext i32 {bits} to i64\n"));
                Ok(temp)
            }
            Ty::String | Ty::Str | Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. } => {
                self.out.push_str(&format!(
                    "  {temp} = ptrtoint ptr {} to i64\n",
                    value.operand
                ));
                Ok(temp)
            }
            other => Err(CodegenError::Unsupported(format!(
                "enum payload of type `{}`",
                other.display()
            ))),
        }
    }

    /// Lower `&&` / `||` with genuine short-circuit evaluation.
    ///
    /// Both operators used to be emitted as eager LLVM `and`/`or`, which
    /// evaluated the right-hand side even when the left-hand side already
    /// decided the result.  That is observable (side effects) and can execute
    /// a division by zero or an out-of-bounds access hidden behind the guard.
    fn gen_short_circuit(
        &mut self,
        op: BinOp,
        lhs: &IrExpr,
        rhs: &IrExpr,
    ) -> Result<Value, CodegenError> {
        let lhs = self.gen_expr(lhs)?;
        let slot = self.new_temp();
        self.out.push_str(&format!(
            "  {slot} = alloca i1\n  store i1 {}, ptr {slot}\n",
            lhs.operand
        ));
        let short_label = self.new_label();
        let rhs_label = self.new_label();
        let merge_label = self.new_label();
        let (true_label, false_label) = match op {
            BinOp::And => (&rhs_label, &short_label),
            BinOp::Or => (&short_label, &rhs_label),
            _ => unreachable!("short-circuit lowering only handles && and ||"),
        };
        self.out.push_str(&format!(
            "  br i1 {}, label %{true_label}, label %{false_label}\n",
            lhs.operand
        ));

        self.out.push_str(&format!("{short_label}:\n"));
        self.terminated = false;
        self.out.push_str(&format!("  br label %{merge_label}\n"));

        self.out.push_str(&format!("{rhs_label}:\n"));
        self.terminated = false;
        let rhs = self.gen_expr(rhs)?;
        if !self.terminated {
            self.out.push_str(&format!(
                "  store i1 {}, ptr {slot}\n  br label %{merge_label}\n",
                rhs.operand
            ));
        }

        self.out.push_str(&format!("{merge_label}:\n"));
        self.terminated = false;
        let result = self.new_temp();
        self.out
            .push_str(&format!("  {result} = load i1, ptr {slot}\n"));
        Ok(Value {
            operand: result,
            ty: Ty::Bool,
        })
    }

    /// Emit checked integer division/remainder/shift operations.
    ///
    /// LLVM defines division by zero, `INT_MIN / -1`, and shift counts greater
    /// than or equal to the bit width as poison.  Safe source code must not be
    /// able to reach those operations, so trap before the instruction.
    fn emit_integer_arithmetic_checks(
        &mut self,
        op: BinOp,
        lhs: &Value,
        rhs: &Value,
        llvm_ty: &str,
    ) -> Result<(), CodegenError> {
        if lhs.ty.is_float() {
            return Ok(());
        }
        let (condition, kind) = match op {
            BinOp::Div | BinOp::Rem => {
                let zero = self.new_temp();
                self.out.push_str(&format!(
                    "  {zero} = icmp eq {llvm_ty} {}, 0\n",
                    rhs.operand
                ));
                if is_signed(&lhs.ty) {
                    let bits = bit_width(&lhs.ty);
                    let min_value = if bits == 128 {
                        i128::MIN
                    } else {
                        -(1i128 << (bits - 1))
                    };
                    let min = self.new_temp();
                    let neg_one = self.new_temp();
                    let overflow = self.new_temp();
                    let both = self.new_temp();
                    self.out.push_str(&format!(
                        "  {min} = icmp eq {llvm_ty} {}, {min_value}\n  {neg_one} = icmp eq {llvm_ty} {}, -1\n  {overflow} = and i1 {min}, {neg_one}\n  {both} = or i1 {zero}, {overflow}\n",
                        lhs.operand, rhs.operand
                    ));
                    (both, 0)
                } else {
                    (zero, 0)
                }
            }
            BinOp::Shl | BinOp::Shr => {
                let bits = bit_width(&lhs.ty);
                let condition = self.new_temp();
                self.out.push_str(&format!(
                    "  {condition} = icmp uge {llvm_ty} {}, {bits}\n",
                    rhs.operand
                ));
                (condition, 2)
            }
            _ => return Ok(()),
        };
        let ok_label = self.new_label();
        let fail_label = self.new_label();
        self.out.push_str(&format!(
            "  br i1 {condition}, label %{fail_label}, label %{ok_label}\n{fail_label}:\n  call void @saq_arith_fail(i32 {kind})\n  unreachable\n{ok_label}:\n"
        ));
        self.terminated = false;
        Ok(())
    }

    fn gen_binary(
        &mut self,
        op: BinOp,
        lhs: &Value,
        rhs: &Value,
        result_ty: &Ty,
    ) -> Result<Value, CodegenError> {
        // String equality must compare contents, not pointer identity.
        if matches!(op, BinOp::Eq | BinOp::Ne) && matches!(lhs.ty, Ty::String | Ty::Str) {
            let equal = self.new_temp();
            self.out.push_str(&format!(
                "  {equal} = call i32 @saq_str_eq(ptr {}, ptr {})\n",
                lhs.operand, rhs.operand
            ));
            let result = self.new_temp();
            self.out.push_str(&format!(
                "  {result} = icmp {} i32 {equal}, 0\n",
                if op == BinOp::Eq { "ne" } else { "eq" }
            ));
            return Ok(Value {
                operand: result,
                ty: Ty::Bool,
            });
        }
        let llvm_ty = self.llvm_ty(&lhs.ty)?;
        self.emit_integer_arithmetic_checks(op, lhs, rhs, &llvm_ty)?;
        let (instruction, is_compare) = match op {
            BinOp::Add => ("add", false),
            BinOp::Sub => ("sub", false),
            BinOp::Mul => ("mul", false),
            BinOp::Div => {
                if lhs.ty.is_float() {
                    ("fdiv", false)
                } else if is_signed(&lhs.ty) {
                    ("sdiv", false)
                } else {
                    ("udiv", false)
                }
            }
            BinOp::Rem => {
                if lhs.ty.is_float() {
                    ("frem", false)
                } else if is_signed(&lhs.ty) {
                    ("srem", false)
                } else {
                    ("urem", false)
                }
            }
            BinOp::And => ("and", false),
            BinOp::Or => ("or", false),
            BinOp::BitAnd => ("and", false),
            BinOp::BitOr => ("or", false),
            BinOp::BitXor => ("xor", false),
            BinOp::Shl => ("shl", false),
            BinOp::Shr => {
                if is_signed(&lhs.ty) {
                    ("ashr", false)
                } else {
                    ("lshr", false)
                }
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => ("cmp", true),
        };

        let temp = self.new_temp();
        if is_compare {
            let predicate = match (op, lhs.ty.is_float()) {
                (BinOp::Eq, true) => "oeq",
                (BinOp::Ne, true) => "une",
                (BinOp::Lt, true) => "olt",
                (BinOp::Le, true) => "ole",
                (BinOp::Gt, true) => "ogt",
                (BinOp::Ge, true) => "oge",
                (BinOp::Eq, false) => "eq",
                (BinOp::Ne, false) => "ne",
                (BinOp::Lt, false) if is_signed(&lhs.ty) => "slt",
                (BinOp::Le, false) if is_signed(&lhs.ty) => "sle",
                (BinOp::Gt, false) if is_signed(&lhs.ty) => "sgt",
                (BinOp::Ge, false) if is_signed(&lhs.ty) => "sge",
                (BinOp::Lt, false) => "ult",
                (BinOp::Le, false) => "ule",
                (BinOp::Gt, false) => "ugt",
                (BinOp::Ge, false) => "uge",
                _ => "eq",
            };
            let instruction = if lhs.ty.is_float() { "fcmp" } else { "icmp" };
            self.out.push_str(&format!(
                "  {temp} = {instruction} {predicate} {llvm_ty} {}, {}\n",
                lhs.operand, rhs.operand
            ));
        } else {
            let instruction = if lhs.ty.is_float() {
                match op {
                    BinOp::Add => "fadd",
                    BinOp::Sub => "fsub",
                    BinOp::Mul => "fmul",
                    _ => instruction,
                }
            } else {
                instruction
            };
            self.out.push_str(&format!(
                "  {temp} = {instruction} {llvm_ty} {}, {}\n",
                lhs.operand, rhs.operand
            ));
        }

        Ok(Value {
            operand: temp,
            ty: result_ty.clone(),
        })
    }

    fn gen_unary(
        &mut self,
        op: UnOp,
        value: &Value,
        result_ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let temp = self.new_temp();
        let llvm_ty = self.llvm_ty(&value.ty)?;
        match op {
            UnOp::Neg => {
                if value.ty.is_float() {
                    self.out
                        .push_str(&format!("  {temp} = fneg {llvm_ty} {}\n", value.operand));
                } else {
                    self.out
                        .push_str(&format!("  {temp} = sub {llvm_ty} 0, {}\n", value.operand));
                }
            }
            UnOp::Not => {
                if matches!(value.ty, Ty::Bool) {
                    self.out
                        .push_str(&format!("  {temp} = xor i1 true, {}\n", value.operand));
                } else {
                    self.out
                        .push_str(&format!("  {temp} = xor {llvm_ty} {}, -1\n", value.operand));
                }
            }
            _ => {
                return Err(CodegenError::Unsupported(
                    "this unary operator is lowered elsewhere".into(),
                ));
            }
        }
        Ok(Value {
            operand: temp,
            ty: result_ty.clone(),
        })
    }

    fn gen_cast(&mut self, inner: &IrExpr, target: &Ty) -> Result<Value, CodegenError> {
        let value = self.gen_expr(inner)?;
        let source_ty = value.ty.clone();
        // Same-width integer/float casts (for example `i32 as u32` or
        // `f64 as f64`) are no-ops.  Emitting `sext i32 ... to i32` is invalid
        // LLVM IR and used to make `check`-accepted programs fail in clang.
        if source_ty == *target
            || (source_ty.is_integer()
                && target.is_integer()
                && bit_width(target) == bit_width(&source_ty))
        {
            return Ok(Value {
                operand: value.operand,
                ty: target.clone(),
            });
        }
        let source = self.llvm_ty(&source_ty)?;
        let dest = self.llvm_ty(target)?;
        if source_ty.is_float() && target.is_integer() {
            self.emit_float_to_int_checks(&value.operand, &source, target)?;
        }
        let temp = self.new_temp();
        let instruction = match (&source_ty, target) {
            (a, b) if a.is_integer() && b.is_integer() => {
                if bit_width(b) < bit_width(a) {
                    "trunc"
                } else if is_signed(a) {
                    "sext"
                } else {
                    "zext"
                }
            }
            (a, b) if a.is_integer() && b.is_float() => {
                if is_signed(a) {
                    "sitofp"
                } else {
                    "uitofp"
                }
            }
            (a, b) if a.is_float() && b.is_integer() => {
                if is_signed(b) {
                    "fptosi"
                } else {
                    "fptoui"
                }
            }
            (a, b) if a.is_float() && b.is_float() => {
                if bit_width(b) < bit_width(a) {
                    "fptrunc"
                } else {
                    "fpext"
                }
            }
            (Ty::Bool, b) if b.is_integer() => "zext",
            _ => {
                return Err(CodegenError::Unsupported(format!(
                    "cast from `{}` to `{}`",
                    source_ty.display(),
                    target.display()
                )));
            }
        };
        self.out.push_str(&format!(
            "  {temp} = {instruction} {source} {} to {dest}\n",
            value.operand
        ));
        Ok(Value {
            operand: temp,
            ty: target.clone(),
        })
    }

    /// LLVM's `fptosi`/`fptoui` produce poison when the source is outside the
    /// destination range (including NaN and infinities). Check the open upper
    /// bound so values such as `2^63` do not slip through rounded constants.
    fn emit_float_to_int_checks(
        &mut self,
        operand: &str,
        llvm_float_ty: &str,
        target: &Ty,
    ) -> Result<(), CodegenError> {
        let bits = bit_width(target);
        if bits == 0 {
            return Err(CodegenError::Unsupported(
                "float cast to a non-integer type".into(),
            ));
        }
        let signed = is_signed(target);
        let lower = if signed {
            -2f64.powi(bits as i32 - 1)
        } else {
            0.0
        };
        let upper = 2f64.powi(if signed { bits as i32 - 1 } else { bits as i32 });
        let ge = self.new_temp();
        let lt = self.new_temp();
        let ok = self.new_temp();
        let lower = llvm_float_constant(lower, llvm_float_ty == "float");
        let upper = llvm_float_constant(upper, llvm_float_ty == "float");
        self.out.push_str(&format!(
            "  {ge} = fcmp oge {llvm_float_ty} {operand}, {lower}\n  {lt} = fcmp olt {llvm_float_ty} {operand}, {upper}\n  {ok} = and i1 {ge}, {lt}\n"
        ));
        let ok_label = self.new_label();
        let fail_label = self.new_label();
        self.out.push_str(&format!(
            "  br i1 {ok}, label %{ok_label}, label %{fail_label}\n{fail_label}:\n  call void @saq_arith_fail(i32 3)\n  unreachable\n{ok_label}:\n"
        ));
        self.terminated = false;
        Ok(())
    }

    fn decode_i64(&mut self, bits: &str, ty: &Ty) -> Result<String, CodegenError> {
        let temp = self.new_temp();
        match ty {
            Ty::Unit => Ok("0".to_string()),
            Ty::I64 | Ty::U64 | Ty::Usize | Ty::Isize => Ok(bits.to_string()),
            Ty::I8 | Ty::U8 => {
                self.out
                    .push_str(&format!("  {temp} = trunc i64 {bits} to i8\n"));
                Ok(temp)
            }
            Ty::I16 | Ty::U16 => {
                self.out
                    .push_str(&format!("  {temp} = trunc i64 {bits} to i16\n"));
                Ok(temp)
            }
            Ty::I32 | Ty::U32 | Ty::Char => {
                self.out
                    .push_str(&format!("  {temp} = trunc i64 {bits} to i32\n"));
                Ok(temp)
            }
            Ty::Bool => {
                self.out
                    .push_str(&format!("  {temp} = trunc i64 {bits} to i1\n"));
                Ok(temp)
            }
            Ty::F64 => {
                self.out
                    .push_str(&format!("  {temp} = bitcast i64 {bits} to double\n"));
                Ok(temp)
            }
            Ty::F32 => {
                let narrowed = self.new_temp();
                self.out
                    .push_str(&format!("  {narrowed} = trunc i64 {bits} to i32\n"));
                self.out
                    .push_str(&format!("  {temp} = bitcast i32 {narrowed} to float\n"));
                Ok(temp)
            }
            Ty::String | Ty::Str | Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. } => {
                self.out
                    .push_str(&format!("  {temp} = inttoptr i64 {bits} to ptr\n"));
                Ok(temp)
            }
            other => Err(CodegenError::Unsupported(format!(
                "multi-shot value of type `{}`",
                other.display()
            ))),
        }
    }

    fn gen_builtin(
        &mut self,
        name: &str,
        args: &[IrExpr],
        result_ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let values = args
            .iter()
            .map(|arg| self.gen_expr(arg))
            .collect::<Result<Vec<_>, _>>()?;
        match name {
            "box_new" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing box value".into()))?;
                let value_ty = self.llvm_ty(&value.ty)?;
                let size_ptr = self.new_temp();
                self.out.push_str(&format!(
                    "  {size_ptr} = getelementptr {value_ty}, ptr null, i32 1\n"
                ));
                let size = self.new_temp();
                self.out
                    .push_str(&format!("  {size} = ptrtoint ptr {size_ptr} to i64\n"));
                let pointer = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = call ptr @saq_alloc(i64 {size})\n"
                ));
                let is_null = self.new_temp();
                self.out
                    .push_str(&format!("  {is_null} = icmp eq ptr {pointer}, null\n"));
                let failed = self.new_label();
                let ready = self.new_label();
                self.out.push_str(&format!(
                    "  br i1 {is_null}, label %{failed}, label %{ready}\n{failed}:\n"
                ));
                let message = self.string_literal("Box allocation failed");
                let symbol = if self.options.panic_abort {
                    "saq_panic_abort"
                } else {
                    "saq_panic"
                };
                self.out.push_str(&format!(
                    "  call void @{symbol}(ptr {message})\n  unreachable\n{ready}:\n"
                ));
                self.terminated = false;
                self.out.push_str(&format!(
                    "  store {value_ty} {}, ptr {pointer}\n",
                    value.operand
                ));
                Ok(Value {
                    operand: pointer,
                    ty: result_ty.clone(),
                })
            }
            "box_get" => {
                let argument = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing box reference".into()))?;
                let pointer = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = load ptr, ptr {}\n",
                    argument.operand
                ));
                let llvm_ty = self.llvm_ty(result_ty)?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = load {llvm_ty}, ptr {pointer}\n"
                ));
                Ok(Value {
                    operand: value,
                    ty: result_ty.clone(),
                })
            }
            "box_take" => {
                let argument = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing box value".into()))?;
                let llvm_ty = self.llvm_ty(result_ty)?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = load {llvm_ty}, ptr {}\n",
                    argument.operand
                ));
                self.out.push_str(&format!(
                    "  call void @saq_dealloc(ptr {})\n",
                    argument.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: result_ty.clone(),
                })
            }
            "box_free" => {
                let argument = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing box value".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_dealloc(ptr {})\n",
                    argument.operand
                ));
                Ok(Value::unit())
            }
            "vec_new" => {
                let Ty::Generic(type_name, type_args) = result_ty else {
                    return Err(CodegenError::Unsupported(
                        "`vec_new` requires a Vec<T> result".into(),
                    ));
                };
                if type_name != "Vec" || type_args.len() != 1 {
                    return Err(CodegenError::Unsupported(
                        "`vec_new` requires a Vec<T> result".into(),
                    ));
                }
                let element = &type_args[0];
                let element_ty = self.llvm_ty(element)?;
                let size_ptr = self.new_temp();
                self.out.push_str(&format!(
                    "  {size_ptr} = getelementptr {element_ty}, ptr null, i32 1\n"
                ));
                let size = self.new_temp();
                self.out
                    .push_str(&format!("  {size} = ptrtoint ptr {size_ptr} to i64\n"));
                let handle = self.new_temp();
                self.out
                    .push_str(&format!("  {handle} = call i64 @saq_vec_new(i64 {size})\n"));
                let struct_ty = self.llvm_ty(result_ty)?;
                let slot = self.new_temp();
                self.out
                    .push_str(&format!("  {slot} = alloca {struct_ty}\n"));
                let field = self.new_temp();
                self.out.push_str(&format!(
                    "  {field} = getelementptr inbounds {struct_ty}, ptr {slot}, i32 0, i32 0\n  store i64 {handle}, ptr {field}\n"
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = load {struct_ty}, ptr {slot}\n"));
                Ok(Value {
                    operand: value,
                    ty: result_ty.clone(),
                })
            }
            "vec_push" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing vec value".into()))?;
                let value_ty = self.llvm_ty(&value.ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {value_ty}\n  store {value_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_vec_push(i64 {}, ptr {slot})\n",
                    handle.operand
                ));
                let ok = self.new_temp();
                self.out
                    .push_str(&format!("  {ok} = icmp ne i32 {status}, 0\n"));
                Ok(Value {
                    operand: ok,
                    ty: Ty::Bool,
                })
            }
            "vec_set" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let index = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing vec index".into()))?;
                let value = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing vec value".into()))?;
                let index64 = self.new_temp();
                self.out.push_str(&format!(
                    "  {index64} = sext i32 {} to i64\n",
                    index.operand
                ));
                let value_ty = self.llvm_ty(&value.ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {value_ty}\n  store {value_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_vec_set(i64 {}, i64 {index64}, ptr {slot})\n",
                    handle.operand
                ));
                let ok = self.new_temp();
                self.out
                    .push_str(&format!("  {ok} = icmp ne i32 {status}, 0\n"));
                Ok(Value {
                    operand: ok,
                    ty: Ty::Bool,
                })
            }
            "vec_get" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let index = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing vec index".into()))?;
                let index64 = self.new_temp();
                self.out.push_str(&format!(
                    "  {index64} = sext i32 {} to i64\n",
                    index.operand
                ));
                let llvm_ty = self.llvm_ty(result_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} zeroinitializer, ptr {slot}\n"
                ));
                self.out.push_str(&format!(
                    "  call i32 @saq_vec_get_into(i64 {}, i64 {index64}, ptr {slot})\n",
                    handle.operand
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = load {llvm_ty}, ptr {slot}\n"));
                Ok(Value {
                    operand: value,
                    ty: result_ty.clone(),
                })
            }
            "vec_pop" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let llvm_ty = self.llvm_ty(result_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} zeroinitializer, ptr {slot}\n"
                ));
                self.out.push_str(&format!(
                    "  call i32 @saq_vec_pop_into(i64 {}, ptr {slot})\n",
                    handle.operand
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = load {llvm_ty}, ptr {slot}\n"));
                Ok(Value {
                    operand: value,
                    ty: result_ty.clone(),
                })
            }
            "vec_data" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_vec_data(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "vec_len" | "vec_capacity" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let symbol = if name == "vec_len" {
                    "saq_vec_len"
                } else {
                    "saq_vec_capacity"
                };
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @{symbol}(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "vec_truncate" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let len = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing vec length".into()))?;
                let len64 = self.new_temp();
                self.out
                    .push_str(&format!("  {len64} = sext i32 {} to i64\n", len.operand));
                self.out.push_str(&format!(
                    "  call void @saq_vec_truncate(i64 {}, i64 {len64})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "vec_clear" | "vec_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vec handle".into()))?;
                let symbol = if name == "vec_clear" {
                    "saq_vec_clear"
                } else {
                    "saq_vec_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "print_i32" | "println_i32" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing print argument".into()))?;
                let fmt = if name.ends_with("_nl") || name == "println_i32" {
                    "@.fmt_i32_nl"
                } else {
                    "@.fmt_i32"
                };
                self.out.push_str(&format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, i32 {})\n",
                    value.operand
                ));
                Ok(Value::unit())
            }
            "print_i64" | "println_i64" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing print argument".into()))?;
                let fmt = if name == "println_i64" {
                    "@.fmt_i64_nl"
                } else {
                    "@.fmt_i64"
                };
                self.out.push_str(&format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, i64 {})\n",
                    value.operand
                ));
                Ok(Value::unit())
            }
            "print_bool" | "println_bool" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing print argument".into()))?;
                let extended = self.new_temp();
                self.out.push_str(&format!(
                    "  {extended} = zext i1 {} to i32\n",
                    value.operand
                ));
                let fmt = if name == "println_bool" {
                    "@.fmt_i32_nl"
                } else {
                    "@.fmt_i32"
                };
                self.out.push_str(&format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, i32 {extended})\n"
                ));
                Ok(Value::unit())
            }
            "print_f64" | "println_f64" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing print argument".into()))?;
                let fmt = if name == "println_f64" {
                    "@.fmt_f64_nl"
                } else {
                    "@.fmt_f64"
                };
                self.out.push_str(&format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, double {})\n",
                    value.operand
                ));
                Ok(Value::unit())
            }
            "process_spawn" => {
                let program = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process program".into()))?;
                let args = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing process args".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_process_spawn(ptr {}, ptr {})\n",
                    program.operand, args.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "process_spawn_pty" => {
                let program = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process program".into()))?;
                let args = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing process args".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_process_spawn_pty(ptr {}, ptr {})\n",
                    program.operand, args.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "process_spawn_pty_argv" => {
                let program = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process program".into()))?;
                let args = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing process args".into()))?;
                let cwd = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing process cwd".into()))?;
                let env = values
                    .get(3)
                    .ok_or_else(|| CodegenError::Unsupported("missing process env".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_process_spawn_pty_argv(ptr {}, ptr {}, ptr {}, ptr {})\n",
                    program.operand, args.operand, cwd.operand, env.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "process_signal" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let sig = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing signal number".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_signal(i64 {}, i32 {})\n",
                    handle.operand, sig.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_signal_group" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let sig = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing signal number".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_signal_group(i64 {}, i32 {})\n",
                    handle.operand, sig.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_set_pty_size" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let rows = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing PTY rows".into()))?;
                let cols = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing PTY cols".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_set_pty_size(i64 {}, i32 {}, i32 {})\n",
                    handle.operand, rows.operand, cols.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_pty_rows" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let rows = self.new_temp();
                self.out.push_str(&format!(
                    "  {rows} = call i32 @saq_process_pty_rows(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: rows,
                    ty: Ty::I32,
                })
            }
            "process_pty_cols" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let cols = self.new_temp();
                self.out.push_str(&format!(
                    "  {cols} = call i32 @saq_process_pty_cols(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: cols,
                    ty: Ty::I32,
                })
            }
            "process_is_pty" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let is_pty = self.new_temp();
                self.out.push_str(&format!(
                    "  {is_pty} = call i32 @saq_process_is_pty(i64 {})\n",
                    handle.operand
                ));
                let boolean = self.new_temp();
                self.out
                    .push_str(&format!("  {boolean} = icmp ne i32 {is_pty}, 0\n"));
                Ok(Value {
                    operand: boolean,
                    ty: Ty::Bool,
                })
            }
            "process_spawn_argv" => {
                let program = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process program".into()))?;
                let args = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing process args".into()))?;
                let cwd = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing process cwd".into()))?;
                let env = values
                    .get(3)
                    .ok_or_else(|| CodegenError::Unsupported("missing process env".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_process_spawn_argv(ptr {}, ptr {}, ptr {}, ptr {})\n",
                    program.operand, args.operand, cwd.operand, env.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "process_spawn_vectors" => {
                let program = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process program".into()))?;
                let argv = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing argv vector".into()))?;
                let cwd = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing process cwd".into()))?;
                let env = values
                    .get(3)
                    .ok_or_else(|| CodegenError::Unsupported("missing env vector".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_process_spawn_vectors(ptr {}, i64 {}, ptr {}, i64 {})\n",
                    program.operand, argv.operand, cwd.operand, env.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "process_vector_new" => {
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_process_vector_new()\n"
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "process_vector_push" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vector handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing vector value".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_vector_push(i64 {}, ptr {})\n",
                    handle.operand, value.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_vector_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing vector handle".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_process_vector_free(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "process_pid" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let pid = self.new_temp();
                self.out.push_str(&format!(
                    "  {pid} = call i32 @saq_process_pid(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: pid,
                    ty: Ty::I32,
                })
            }
            "process_try_read_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_try_read_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let line = self.new_temp();
                self.out.push_str(&format!(
                    "  {line} = call ptr @saq_process_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: line,
                    ty: Ty::String,
                })
            }
            "process_try_read_stderr_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_try_read_stderr_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_stderr_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let line = self.new_temp();
                self.out.push_str(&format!(
                    "  {line} = call ptr @saq_process_stderr_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: line,
                    ty: Ty::String,
                })
            }
            "process_write" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let line = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing process line".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_write_line(i64 {}, ptr {})\n",
                    handle.operand, line.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_flush" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_flush(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_close_stdin" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_process_close_stdin(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "process_try_wait_into" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let out = values.get(1).ok_or_else(|| {
                    CodegenError::Unsupported("missing process status destination".into())
                })?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_try_wait_into(i64 {}, ptr {})\n",
                    handle.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_process_free(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "process_cancel" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let grace = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing process grace".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_cancel(i64 {}, i32 {})\n",
                    handle.operand, grace.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_kill" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_kill(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_exit_code" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_process_exit_code(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "process_termination_signal" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let signal = self.new_temp();
                self.out.push_str(&format!(
                    "  {signal} = call i32 @saq_process_termination_signal(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: signal,
                    ty: Ty::I32,
                })
            }
            "process_is_running" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing process handle".into()))?;
                let running = self.new_temp();
                self.out.push_str(&format!(
                    "  {running} = call i32 @saq_process_is_running(i64 {})\n",
                    handle.operand
                ));
                let boolean = self.new_temp();
                self.out
                    .push_str(&format!("  {boolean} = icmp ne i32 {running}, 0\n"));
                Ok(Value {
                    operand: boolean,
                    ty: Ty::Bool,
                })
            }
            "unix_listener_new" => {
                let path = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix path".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_unix_listener_new(ptr {})\n",
                    path.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "unix_listener_try_accept" => {
                let listener = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix listener".into()))?;
                let stream = self.new_temp();
                self.out.push_str(&format!(
                    "  {stream} = call i64 @saq_unix_listener_try_accept(i64 {})\n",
                    listener.operand
                ));
                Ok(Value {
                    operand: stream,
                    ty: Ty::U64,
                })
            }
            "unix_listener_free" => {
                let listener = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix listener".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_unix_listener_free(i64 {})\n",
                    listener.operand
                ));
                Ok(Value::unit())
            }
            "unix_connect_start" => {
                let path = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix path".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_unix_connect_start(ptr {})\n",
                    path.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "unix_connect_status" => {
                let stream = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix stream".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_unix_connect_status(i64 {})\n",
                    stream.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "unix_stream_try_read_line" => {
                let stream = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix stream".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_unix_stream_try_read_line(i64 {})\n",
                    stream.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "unix_stream_line" => {
                let stream = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix stream".into()))?;
                let line = self.new_temp();
                self.out.push_str(&format!(
                    "  {line} = call ptr @saq_unix_stream_line(i64 {})\n",
                    stream.operand
                ));
                Ok(Value {
                    operand: line,
                    ty: Ty::String,
                })
            }
            "unix_stream_write_line" => {
                let stream = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix stream".into()))?;
                let line = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing unix line".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_unix_stream_write_line(i64 {}, ptr {})\n",
                    stream.operand, line.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "unix_stream_flush" => {
                let stream = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix stream".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_unix_stream_flush(i64 {})\n",
                    stream.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "unix_stream_free" => {
                let stream = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing unix stream".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_unix_stream_free(i64 {})\n",
                    stream.operand
                ));
                Ok(Value::unit())
            }
            "tcp_listener_new" => {
                let host = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp host".into()))?;
                let port = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp port".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_tcp_listener_new(ptr {}, i32 {})\n",
                    host.operand, port.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "tcp_listener_port" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp listener".into()))?;
                let port = self.new_temp();
                self.out.push_str(&format!(
                    "  {port} = call i32 @saq_tcp_listener_port(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: port,
                    ty: Ty::I32,
                })
            }
            "tcp_listener_try_accept" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp listener".into()))?;
                let stream = self.new_temp();
                self.out.push_str(&format!(
                    "  {stream} = call i64 @saq_tcp_listener_try_accept(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: stream,
                    ty: Ty::U64,
                })
            }
            "tcp_listener_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp listener".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_tcp_listener_free(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "tcp_connect_start" => {
                let host = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp host".into()))?;
                let port = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp port".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_tcp_connect_start(ptr {}, i32 {})\n",
                    host.operand, port.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "tcp_connect_status" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp stream".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_tcp_connect_status(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "timer_cancel_task" => {
                let timer = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing timer".into()))?;
                let task = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing task".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_timer_cancel_task(i64 {}, i64 {})\n",
                    timer.operand, task.operand
                ));
                Ok(Value::unit())
            }
            "timer_sleep_ms" => Err(CodegenError::Unsupported(
                "`timer_sleep_ms` must be used as a statement in an async function; synchronous calls are rejected".into(),
            )),
            "tcp_stream_wait_readable" | "tcp_stream_wait_writable" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing stream handle".into()))?;
                let millis = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing timeout".into()))?;
                let symbol = if name == "tcp_stream_wait_readable" {
                    "saq_tcp_stream_wait_readable"
                } else {
                    "saq_tcp_stream_wait_writable"
                };
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @{symbol}(i64 {}, i32 {})\n",
                    handle.operand, millis.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "unix_stream_wait_readable" | "unix_stream_wait_writable" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing stream handle".into()))?;
                let millis = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing timeout".into()))?;
                let symbol = if name == "unix_stream_wait_readable" {
                    "saq_unix_stream_wait_readable"
                } else {
                    "saq_unix_stream_wait_writable"
                };
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @{symbol}(i64 {}, i32 {})\n",
                    handle.operand, millis.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "tcp_stream_try_read_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp stream".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_tcp_stream_try_read_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "tcp_stream_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp stream".into()))?;
                let line = self.new_temp();
                self.out.push_str(&format!(
                    "  {line} = call ptr @saq_tcp_stream_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: line,
                    ty: Ty::String,
                })
            }
            "tcp_stream_write_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp stream".into()))?;
                let line = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp line".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_tcp_stream_write_line(i64 {}, ptr {})\n",
                    handle.operand, line.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "tcp_stream_flush" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp stream".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_tcp_stream_flush(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "tcp_stream_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing tcp stream".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_tcp_stream_free(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "str_len" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing string".into()))?;
                let length = self.new_temp();
                self.out.push_str(&format!(
                    "  {length} = call i32 @saq_str_len(ptr {})\n",
                    value.operand
                ));
                Ok(Value {
                    operand: length,
                    ty: Ty::I32,
                })
            }
            "str_eq" => {
                let left = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing left string".into()))?;
                let right = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing right string".into()))?;
                let equal = self.new_temp();
                self.out.push_str(&format!(
                    "  {equal} = call i32 @saq_str_eq(ptr {}, ptr {})\n",
                    left.operand, right.operand
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = icmp ne i32 {equal}, 0\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::Bool,
                })
            }
            "str_eq_ref" => {
                let left = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing left string".into()))?;
                let right = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing right string".into()))?;
                let left = if matches!(left.ty, Ty::Ref { .. }) {
                    let loaded = self.new_temp();
                    self.out
                        .push_str(&format!("  {loaded} = load ptr, ptr {}\n", left.operand));
                    loaded
                } else {
                    left.operand.clone()
                };
                let equal = self.new_temp();
                self.out.push_str(&format!(
                    "  {equal} = call i32 @saq_str_eq(ptr {left}, ptr {})\n",
                    right.operand
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = icmp ne i32 {equal}, 0\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::Bool,
                })
            }
            "udp_socket_new" => {
                let host = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp host".into()))?;
                let port = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing udp port".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_udp_socket_new(ptr {}, i32 {})\n",
                    host.operand, port.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "udp_socket_port" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                let port = self.new_temp();
                self.out.push_str(&format!(
                    "  {port} = call i32 @saq_udp_socket_port(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: port,
                    ty: Ty::I32,
                })
            }
            "udp_socket_try_recv" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_udp_socket_try_recv(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "udp_socket_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                let line = self.new_temp();
                self.out.push_str(&format!(
                    "  {line} = call ptr @saq_udp_socket_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: line,
                    ty: Ty::String,
                })
            }
            "udp_socket_peer_host" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                let host = self.new_temp();
                self.out.push_str(&format!(
                    "  {host} = call ptr @saq_udp_socket_peer_host(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: host,
                    ty: Ty::String,
                })
            }
            "udp_socket_peer_port" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                let port = self.new_temp();
                self.out.push_str(&format!(
                    "  {port} = call i32 @saq_udp_socket_peer_port(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: port,
                    ty: Ty::I32,
                })
            }
            "udp_socket_send_to" => {
                let socket = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                let host = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing udp host".into()))?;
                let port = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing udp port".into()))?;
                let line = values
                    .get(3)
                    .ok_or_else(|| CodegenError::Unsupported("missing udp line".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_udp_socket_send_to(i64 {}, ptr {}, i32 {}, ptr {})\n",
                    socket.operand, host.operand, port.operand, line.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "udp_socket_flush" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_udp_socket_flush(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "udp_socket_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing udp socket".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_udp_socket_free(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "file_open" => {
                let path = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing file path".into()))?;
                let mode = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing file mode".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_file_open(ptr {}, ptr {})\n",
                    path.operand, mode.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "file_try_read_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing file handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_file_try_read_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "file_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing file handle".into()))?;
                let line = self.new_temp();
                self.out.push_str(&format!(
                    "  {line} = call ptr @saq_file_line(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: line,
                    ty: Ty::String,
                })
            }
            "string_free" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing string value".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_string_free(ptr {})\n",
                    value.operand
                ));
                Ok(Value {
                    operand: "0".to_string(),
                    ty: Ty::Unit,
                })
            }
            "string_free_ref" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing string reference".into()))?;
                let pointer = if matches!(value.ty, Ty::Ref { .. }) {
                    let loaded = self.new_temp();
                    self.out
                        .push_str(&format!("  {loaded} = load ptr, ptr {}\n", value.operand));
                    loaded
                } else {
                    value.operand.clone()
                };
                self.out
                    .push_str(&format!("  call void @saq_string_free(ptr {pointer})\n"));
                Ok(Value::unit())
            }
            "file_write_line" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing file handle".into()))?;
                let line = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing file line".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_file_write_line(i64 {}, ptr {})\n",
                    handle.operand, line.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "file_flush" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing file handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_file_flush(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "file_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing file handle".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_file_free(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "fs_remove" => {
                let path = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing filesystem path".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_fs_remove(ptr {})\n",
                    path.operand
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = icmp ne i32 {status}, 0\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::Bool,
                })
            }
            "fs_exists" => {
                let path = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing filesystem path".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_fs_exists(ptr {})\n",
                    path.operand
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = icmp ne i32 {status}, 0\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::Bool,
                })
            }
            "print_str" | "println_str" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing print argument".into()))?;
                let fmt = if name == "println_str" {
                    "@.fmt_str_nl"
                } else {
                    "@.fmt_str"
                };
                self.out.push_str(&format!(
                    "  call i32 (ptr, ...) @printf(ptr {fmt}, ptr {})\n",
                    value.operand
                ));
                Ok(Value::unit())
            }
            "task_abort" => {
                let task = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing task handle".into()))?;
                let handle = if matches!(task.ty, Ty::Ref { .. }) {
                    let loaded = self.new_temp();
                    self.out
                        .push_str(&format!("  {loaded} = load ptr, ptr {}\n", task.operand));
                    loaded
                } else {
                    task.operand.clone()
                };
                self.out
                    .push_str(&format!("  call void @saq_task_destroy(ptr {handle})\n"));
                Ok(Value::unit())
            }
            "task_try_result_i32" => {
                let task = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing task handle".into()))?;
                let handle = if matches!(task.ty, Ty::Ref { .. }) {
                    let loaded = self.new_temp();
                    self.out
                        .push_str(&format!("  {loaded} = load ptr, ptr {}\n", task.operand));
                    loaded
                } else {
                    task.operand.clone()
                };
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_task_try_result_i32(ptr {handle})\n"
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "task_result_into" => {
                let task = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing task handle".into()))?;
                let handle = if matches!(task.ty, Ty::Ref { .. }) {
                    let loaded = self.new_temp();
                    self.out
                        .push_str(&format!("  {loaded} = load ptr, ptr {}\n", task.operand));
                    loaded
                } else {
                    task.operand.clone()
                };
                let out = values.get(1).ok_or_else(|| {
                    CodegenError::Unsupported("missing task result destination".into())
                })?;
                let element = match &out.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => {
                        return Err(CodegenError::Unsupported(format!(
                            "task result destination is not a reference: {}",
                            other.display()
                        )))
                    }
                };
                let state = self.new_temp();
                self.out.push_str(&format!(
                    "  {state} = call ptr @saq_task_join(ptr {handle})\n"
                ));
                let function = self.new_temp();
                self.out.push_str(&format!(
                    "  {function} = call ptr @saq_task_result_fn(ptr {handle})\n"
                ));
                if element != Ty::Unit {
                    let llvm_ty = self.llvm_ty(&element)?;
                    let value = self.new_temp();
                    self.out.push_str(&format!(
                        "  {value} = call {llvm_ty} {function}(ptr {state})\n"
                    ));
                    self.out
                        .push_str(&format!("  store {llvm_ty} {value}, ptr {}\n", out.operand));
                }
                Ok(Value::unit())
            }
            "task_handle_u64" => {
                let task = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing task handle".into()))?;
                let handle = if matches!(task.ty, Ty::Ref { .. }) {
                    let loaded = self.new_temp();
                    self.out
                        .push_str(&format!("  {loaded} = load ptr, ptr {}\n", task.operand));
                    loaded
                } else {
                    task.operand.clone()
                };
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = ptrtoint ptr {handle} to i64\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "joinset_i32_new" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @saq_joinset_i32_new()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "joinset_i32_push" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let task = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset task".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_joinset_i32_push(i64 {}, i64 {})\n",
                    set.operand, task.operand
                ));
                Ok(Value::unit())
            }
            "joinset_i32_len" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i32 @saq_joinset_i32_len(i64 {})\n",
                    set.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "joinset_i32_try_sum_into" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let out = values.get(1).ok_or_else(|| {
                    CodegenError::Unsupported("missing joinset destination".into())
                })?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_joinset_i32_try_sum_into(i64 {}, ptr {})\n",
                    set.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "joinset_i32_try_select_into" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let out = values.get(1).ok_or_else(|| {
                    CodegenError::Unsupported("missing joinset destination".into())
                })?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_joinset_i32_try_select_into(i64 {}, ptr {})\n",
                    set.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "joinset_i32_free" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_joinset_i32_free(i64 {})\n",
                    set.operand
                ));
                Ok(Value::unit())
            }
            "task_handle_result_into" => {
                let raw = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing task handle".into()))?;
                let out = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing task destination".into()))?;
                let element = match &out.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => {
                        return Err(CodegenError::Unsupported(format!(
                            "task destination is not a reference: {}",
                            other.display()
                        )))
                    }
                };
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = inttoptr i64 {} to ptr\n",
                    raw.operand
                ));
                let state = self.new_temp();
                self.out.push_str(&format!(
                    "  {state} = call ptr @saq_task_join(ptr {handle})\n"
                ));
                let function = self.new_temp();
                self.out.push_str(&format!(
                    "  {function} = call ptr @saq_task_result_fn(ptr {handle})\n"
                ));
                if element != Ty::Unit {
                    let llvm_ty = self.llvm_ty(&element)?;
                    let value = self.new_temp();
                    self.out.push_str(&format!(
                        "  {value} = call {llvm_ty} {function}(ptr {state})\n"
                    ));
                    self.out
                        .push_str(&format!("  store {llvm_ty} {value}, ptr {}\n", out.operand));
                }
                Ok(Value::unit())
            }
            "task_handle_destroy" => {
                let raw = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing task handle".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = inttoptr i64 {} to ptr\n",
                    raw.operand
                ));
                self.out
                    .push_str(&format!("  call void @saq_task_destroy(ptr {handle})\n"));
                Ok(Value::unit())
            }
            "joinset_generic_new" => {
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_joinset_generic_new()\n"
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "joinset_generic_push" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let task = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset task".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_joinset_generic_push(i64 {}, i64 {})\n",
                    set.operand, task.operand
                ));
                Ok(Value::unit())
            }
            "joinset_generic_len" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i32 @saq_joinset_generic_len(i64 {})\n",
                    set.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "joinset_generic_take_done" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_joinset_generic_take_done(i64 {})\n",
                    set.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "joinset_generic_select_done" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_joinset_generic_select_done(i64 {})\n",
                    set.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "joinset_generic_select_index_done" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                let index = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing index slot".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_joinset_generic_select_index_done(i64 {}, ptr {})\n",
                    set.operand, index.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "joinset_generic_free" => {
                let set = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing joinset".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_joinset_generic_free(i64 {})\n",
                    set.operand
                ));
                Ok(Value::unit())
            }
            "task_is_done" => {
                let task = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing task handle".into()))?;
                let done = self.new_temp();
                self.out.push_str(&format!(
                    "  {done} = call i32 @saq_task_is_done(ptr {})\n",
                    task.operand
                ));
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = icmp ne i32 {done}, 0\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::Bool,
                })
            }
            "yield_now" => Ok(Value::unit()),
            "task_park" => Ok(Value::unit()),
            "run_blocking" => Err(CodegenError::Unsupported(
                "`run_blocking` must be awaited inside `spawn_blocking`".into(),
            )),
            "pin_as_mut" => {
                let pin = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing pin value".into()))?;
                Ok(Value {
                    operand: pin.operand.clone(),
                    ty: result_ty.clone(),
                })
            }
            "waker_current_handle" | "waker_retain_handle" => {
                let value = self.new_temp();
                if let Some(arg) = values.first() {
                    self.out.push_str(&format!(
                        "  {value} = call i64 @saq_{name}(i64 {})\n",
                        arg.operand
                    ));
                } else {
                    self.out.push_str(&format!("  {value} = call i64 @saq_{name}()\n"));
                }
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "waker_wake_handle" | "waker_release_handle" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing waker handle".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_{name}(i64 {})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "waker_park_count" | "waker_wake_count" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @saq_{name}()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "executor_workers" | "executor_pending" | "executor_dropped" | "executor_shutdown" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i32 @saq_{name}()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "executor_configure_workers" => {
                let workers = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing worker count".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_executor_configure_workers(i32 {})\n",
                    workers.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "blocking_pool_workers" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i32 @saq_blocking_workers()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "blocking_pool_configure" => {
                let workers = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing blocking worker count".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_blocking_configure_workers(i32 {})\n",
                    workers.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "mutex_i32_new" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex value".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_mutex_i32_new(i32 {})\n",
                    value.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "mutex_i32_try_lock" | "mutex_i32_lock" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let symbol = if name == "mutex_i32_try_lock" {
                    "saq_mutex_i32_try_lock"
                } else {
                    "saq_mutex_i32_lock"
                };
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @{symbol}(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "mutex_i32_unlock" | "mutex_i32_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let symbol = if name == "mutex_i32_unlock" {
                    "saq_mutex_i32_unlock"
                } else {
                    "saq_mutex_i32_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "mutex_i32_get" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i32 @saq_mutex_i32_get(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "mutex_i32_set" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex value".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_mutex_i32_set(i64 {}, i32 {})\n",
                    handle.operand, value.operand
                ));
                Ok(Value::unit())
            }
            "bcast_generic_new" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @saq_bcast_generic_new()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "bcast_generic_subscribe" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast hub".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_bcast_generic_subscribe(i64 {})\n",
                    hub.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "bcast_generic_send" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast hub".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast value".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_bcast_generic_send(i64 {}, ptr {slot}, i64 {size})\n",
                    hub.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "bcast_generic_try_recv_into" => {
                let rx = values.first().ok_or_else(|| {
                    CodegenError::Unsupported("missing broadcast receiver".into())
                })?;
                let out = values.get(1).ok_or_else(|| {
                    CodegenError::Unsupported("missing broadcast destination".into())
                })?;
                let element = match &out.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => {
                        return Err(CodegenError::Unsupported(format!(
                            "broadcast destination is not a reference: {}",
                            other.display()
                        )))
                    }
                };
                let (size, _) = type_size_align(self.program, &element)?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_bcast_generic_try_recv(i64 {}, ptr {}, i64 {size})\n",
                    rx.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "bcast_generic_close" | "bcast_generic_free_hub" | "bcast_generic_free_rx" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast handle".into()))?;
                let symbol = match name {
                    "bcast_generic_close" => "saq_bcast_generic_close",
                    "bcast_generic_free_hub" => "saq_bcast_generic_free_hub",
                    _ => "saq_bcast_generic_free_rx",
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "bcast_generic_send_owned" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast hub".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast value".into()))?;
                let drop_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast drop".into()))?;
                let clone_glue = values
                    .get(3)
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast clone".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_bcast_generic_send_owned(i64 {}, ptr {slot}, i64 {size}, i64 {}, i64 {})\n",
                    hub.operand, drop_glue.operand, clone_glue.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "watch_generic_new_owned" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch value".into()))?;
                let drop_glue = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch drop".into()))?;
                let clone_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch clone".into()))?;
                let (value_ptr, value_ty) = match &value.ty {
                    Ty::Ref { inner, .. } => (value.operand.clone(), inner.as_ref().clone()),
                    other => {
                        let llvm_ty = self.llvm_ty(other)?;
                        let slot = self.new_temp();
                        self.out.push_str(&format!(
                            "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                        (slot, other.clone())
                    }
                };
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_watch_generic_new_owned(ptr {value_ptr}, i64 {size}, i64 {}, i64 {})\n",
                    drop_glue.operand, clone_glue.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "watch_generic_send_owned" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch hub".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch value".into()))?;
                let drop_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch drop".into()))?;
                let clone_glue = values
                    .get(3)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch clone".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                self.out.push_str(&format!(
                    "  call void @saq_watch_generic_send_owned(i64 {}, ptr {slot}, i64 {size}, i64 {}, i64 {})\n",
                    hub.operand, drop_glue.operand, clone_glue.operand
                ));
                Ok(Value::unit())
            }
            "watch_generic_new" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch value".into()))?;
                let (value_ptr, value_ty) = match &value.ty {
                    Ty::Ref { inner, .. } => (value.operand.clone(), inner.as_ref().clone()),
                    other => {
                        let llvm_ty = self.llvm_ty(other)?;
                        let slot = self.new_temp();
                        self.out.push_str(&format!(
                            "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                        (slot, other.clone())
                    }
                };
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_watch_generic_new(ptr {value_ptr}, i64 {size})\n"
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "watch_generic_subscribe" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch hub".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_watch_generic_subscribe(i64 {})\n",
                    hub.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "watch_generic_send" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch hub".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch value".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                self.out.push_str(&format!(
                    "  call void @saq_watch_generic_send(i64 {}, ptr {slot}, i64 {size})\n",
                    hub.operand
                ));
                Ok(Value::unit())
            }
            "watch_generic_try_recv_into" => {
                let rx = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch receiver".into()))?;
                let out = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch destination".into()))?;
                let element = match &out.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => {
                        return Err(CodegenError::Unsupported(format!(
                            "watch destination is not a reference: {}",
                            other.display()
                        )))
                    }
                };
                let (size, _) = type_size_align(self.program, &element)?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_watch_generic_try_recv(i64 {}, ptr {}, i64 {size})\n",
                    rx.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "watch_generic_close" | "watch_generic_free_hub" | "watch_generic_free_rx" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch handle".into()))?;
                let symbol = match name {
                    "watch_generic_close" => "saq_watch_generic_close",
                    "watch_generic_free_hub" => "saq_watch_generic_free_hub",
                    _ => "saq_watch_generic_free_rx",
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "mutex_generic_new" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex value".into()))?;
                let (value_ptr, value_ty) = match &value.ty {
                    Ty::Ref { inner, .. } => (value.operand.clone(), inner.as_ref().clone()),
                    other => {
                        let llvm_ty = self.llvm_ty(other)?;
                        let slot = self.new_temp();
                        self.out.push_str(&format!(
                            "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                        (slot, other.clone())
                    }
                };
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_mutex_generic_new(ptr {value_ptr}, i64 {size})\n"
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "mutex_generic_try_lock" | "mutex_generic_lock_blocking" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let symbol = if name == "mutex_generic_try_lock" {
                    "saq_mutex_generic_try_lock"
                } else {
                    "saq_mutex_generic_lock"
                };
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @{symbol}(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "mutex_generic_unlock" | "mutex_generic_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let symbol = if name == "mutex_generic_unlock" {
                    "saq_mutex_generic_unlock"
                } else {
                    "saq_mutex_generic_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "mutex_generic_get_into" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let out = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex destination".into()))?;
                let element = match &out.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => {
                        return Err(CodegenError::Unsupported(format!(
                            "mutex destination is not a reference: {}",
                            other.display()
                        )))
                    }
                };
                let (size, _) = type_size_align(self.program, &element)?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_mutex_generic_get_into(i64 {}, ptr {}, i64 {size})\n",
                    handle.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "mutex_generic_set" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex value".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                self.out.push_str(&format!(
                    "  call i32 @saq_mutex_generic_set(i64 {}, ptr {slot}, i64 {size})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "mutex_generic_new_owned" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex value".into()))?;
                let drop_glue = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex drop".into()))?;
                let clone_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex clone".into()))?;
                let (value_ptr, value_ty) = match &value.ty {
                    Ty::Ref { inner, .. } => (value.operand.clone(), inner.as_ref().clone()),
                    other => {
                        let llvm_ty = self.llvm_ty(other)?;
                        let slot = self.new_temp();
                        self.out.push_str(&format!(
                            "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                        (slot, other.clone())
                    }
                };
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_mutex_generic_new_owned(ptr {value_ptr}, i64 {size}, i64 {}, i64 {})\n",
                    drop_glue.operand, clone_glue.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "mutex_generic_set_owned" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex value".into()))?;
                let drop_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing mutex drop".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                self.out.push_str(&format!(
                    "  call i32 @saq_mutex_generic_set_owned(i64 {}, ptr {slot}, i64 {size}, i64 {})\n",
                    handle.operand, drop_glue.operand
                ));
                Ok(Value::unit())
            }
            "rwlock_generic_new_owned" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock value".into()))?;
                let drop_glue = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock drop".into()))?;
                let clone_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock clone".into()))?;
                let (value_ptr, value_ty) = match &value.ty {
                    Ty::Ref { inner, .. } => (value.operand.clone(), inner.as_ref().clone()),
                    other => {
                        let llvm_ty = self.llvm_ty(other)?;
                        let slot = self.new_temp();
                        self.out.push_str(&format!(
                            "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                        (slot, other.clone())
                    }
                };
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_rwlock_generic_new_owned(ptr {value_ptr}, i64 {size}, i64 {}, i64 {})\n",
                    drop_glue.operand, clone_glue.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "rwlock_generic_set_owned" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock value".into()))?;
                let drop_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock drop".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                self.out.push_str(&format!(
                    "  call i32 @saq_rwlock_generic_set_owned(i64 {}, ptr {slot}, i64 {size}, i64 {})\n",
                    handle.operand, drop_glue.operand
                ));
                Ok(Value::unit())
            }
            "rwlock_generic_new" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock value".into()))?;
                let (value_ptr, value_ty) = match &value.ty {
                    Ty::Ref { inner, .. } => (value.operand.clone(), inner.as_ref().clone()),
                    other => {
                        let llvm_ty = self.llvm_ty(other)?;
                        let slot = self.new_temp();
                        self.out.push_str(&format!(
                            "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                            value.operand
                        ));
                        (slot, other.clone())
                    }
                };
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_rwlock_generic_new(ptr {value_ptr}, i64 {size})\n"
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "rwlock_generic_try_read_lock" | "rwlock_generic_try_write_lock" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let symbol = if name == "rwlock_generic_try_read_lock" {
                    "saq_rwlock_generic_try_read_lock"
                } else {
                    "saq_rwlock_generic_try_write_lock"
                };
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @{symbol}(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "rwlock_generic_unlock" | "rwlock_generic_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let symbol = if name == "rwlock_generic_unlock" {
                    "saq_rwlock_generic_unlock"
                } else {
                    "saq_rwlock_generic_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "rwlock_generic_get_into" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let out = values.get(1).ok_or_else(|| {
                    CodegenError::Unsupported("missing rwlock destination".into())
                })?;
                let element = match &out.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => {
                        return Err(CodegenError::Unsupported(format!(
                            "rwlock destination is not a reference: {}",
                            other.display()
                        )))
                    }
                };
                let (size, _) = type_size_align(self.program, &element)?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_rwlock_generic_get_into(i64 {}, ptr {}, i64 {size})\n",
                    handle.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "rwlock_generic_set" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock value".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                self.out.push_str(&format!(
                    "  call i32 @saq_rwlock_generic_set(i64 {}, ptr {slot}, i64 {size})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "mpsc_new" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @saq_mpsc_new()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "mpsc_send" => {
                let channel = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc value".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_mpsc_send(i64 {}, ptr {slot}, i64 {size}, i64 0)\n",
                    channel.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "mpsc_send_owned" => {
                let channel = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc value".into()))?;
                let drop_glue = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc drop glue".into()))?;
                let value_ty = value.ty.clone();
                let llvm_ty = self.llvm_ty(&value_ty)?;
                let (size, _) = type_size_align(self.program, &value_ty)?;
                let slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} {}, ptr {slot}\n",
                    value.operand
                ));
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_mpsc_send(i64 {}, ptr {slot}, i64 {size}, i64 {})\n",
                    channel.operand, drop_glue.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "drop_glue_for" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing drop value".into()))?;
                let ty = match &value.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => other.clone(),
                };
                match self.drop_callback(&ty)? {
                    Some(symbol) => {
                        let bits = self.new_temp();
                        self.out
                            .push_str(&format!("  {bits} = ptrtoint ptr @{symbol} to i64\n"));
                        Ok(Value {
                            operand: bits,
                            ty: Ty::U64,
                        })
                    }
                    None => Ok(Value {
                        operand: "0".to_string(),
                        ty: Ty::U64,
                    }),
                }
            }
            "clone_glue_for" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing clone value".into()))?;
                let ty = match &value.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => other.clone(),
                };
                match self.clone_callback(&ty)? {
                    Some(symbol) => {
                        let bits = self.new_temp();
                        self.out
                            .push_str(&format!("  {bits} = ptrtoint ptr @{symbol} to i64\n"));
                        Ok(Value {
                            operand: bits,
                            ty: Ty::U64,
                        })
                    }
                    None => Ok(Value {
                        operand: "0".to_string(),
                        ty: Ty::U64,
                    }),
                }
            }
            "mpsc_try_recv_into" => {
                let channel = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc handle".into()))?;
                let out = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc destination".into()))?;
                let element = match &out.ty {
                    Ty::Ref { inner, .. } => inner.as_ref().clone(),
                    other => {
                        return Err(CodegenError::Unsupported(format!(
                            "mpsc destination is not a reference: {}",
                            other.display()
                        )))
                    }
                };
                let (size, _) = type_size_align(self.program, &element)?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_mpsc_try_recv(i64 {}, ptr {}, i64 {size})\n",
                    channel.operand, out.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "mpsc_close" | "mpsc_free" => {
                let channel = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing mpsc handle".into()))?;
                let symbol = if name == "mpsc_close" {
                    "saq_mpsc_close"
                } else {
                    "saq_mpsc_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", channel.operand));
                Ok(Value::unit())
            }
            "oneshot_i32_new" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @saq_oneshot_i32_new()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "oneshot_i32_send" => {
                let slot = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing oneshot handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing oneshot value".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_oneshot_i32_send(i64 {}, i32 {})\n",
                    slot.operand, value.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "oneshot_i32_try_recv" => {
                let slot = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing oneshot handle".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_oneshot_i32_try_recv(i64 {})\n",
                    slot.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "oneshot_i32_close" | "oneshot_i32_free" => {
                let slot = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing oneshot handle".into()))?;
                let symbol = if name == "oneshot_i32_close" {
                    "saq_oneshot_i32_close"
                } else {
                    "saq_oneshot_i32_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", slot.operand));
                Ok(Value::unit())
            }
            "bcast_i32_new" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @saq_bcast_i32_new()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "bcast_i32_subscribe" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast hub".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_bcast_i32_subscribe(i64 {})\n",
                    hub.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "bcast_i32_send" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast hub".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast value".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_bcast_i32_send(i64 {}, i32 {})\n",
                    hub.operand, value.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "bcast_i32_try_recv" => {
                let rx = values.first().ok_or_else(|| {
                    CodegenError::Unsupported("missing broadcast receiver".into())
                })?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_bcast_i32_try_recv(i64 {})\n",
                    rx.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "bcast_i32_close" | "bcast_i32_free_hub" | "bcast_i32_free_rx" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing broadcast handle".into()))?;
                let symbol = match name {
                    "bcast_i32_close" => "saq_bcast_i32_close",
                    "bcast_i32_free_hub" => "saq_bcast_i32_free_hub",
                    _ => "saq_bcast_i32_free_rx",
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "watch_i32_new" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch value".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_watch_i32_new(i32 {})\n",
                    value.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "watch_i32_subscribe" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch hub".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_watch_i32_subscribe(i64 {})\n",
                    hub.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "watch_i32_send" => {
                let hub = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch hub".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing watch value".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_watch_i32_send(i64 {}, i32 {})\n",
                    hub.operand, value.operand
                ));
                Ok(Value::unit())
            }
            "watch_i32_try_recv" => {
                let rx = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch receiver".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_watch_i32_try_recv(i64 {})\n",
                    rx.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "watch_i32_close" | "watch_i32_free_hub" | "watch_i32_free_rx" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing watch handle".into()))?;
                let symbol = match name {
                    "watch_i32_close" => "saq_watch_i32_close",
                    "watch_i32_free_hub" => "saq_watch_i32_free_hub",
                    _ => "saq_watch_i32_free_rx",
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "rwlock_i32_new" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock value".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_rwlock_i32_new(i32 {})\n",
                    value.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "rwlock_i32_try_read_lock" | "rwlock_i32_try_write_lock" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let symbol = if name == "rwlock_i32_try_read_lock" {
                    "saq_rwlock_i32_try_read_lock"
                } else {
                    "saq_rwlock_i32_try_write_lock"
                };
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @{symbol}(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "rwlock_i32_unlock" | "rwlock_i32_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let symbol = if name == "rwlock_i32_unlock" {
                    "saq_rwlock_i32_unlock"
                } else {
                    "saq_rwlock_i32_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "rwlock_i32_get" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i32 @saq_rwlock_i32_get(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "rwlock_i32_set" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing rwlock value".into()))?;
                self.out.push_str(&format!(
                    "  call void @saq_rwlock_i32_set(i64 {}, i32 {})\n",
                    handle.operand, value.operand
                ));
                Ok(Value::unit())
            }
            "semaphore_new" => {
                let count = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore count".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_semaphore_new(i64 {})\n",
                    count.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "semaphore_try_acquire" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_semaphore_try_acquire(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "semaphore_release" | "semaphore_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore handle".into()))?;
                let symbol = if name == "semaphore_release" {
                    "saq_semaphore_release"
                } else {
                    "saq_semaphore_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "semaphore_available" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore handle".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_semaphore_available(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "semaphore_i32_new" => {
                let count = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore count".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_semaphore_i32_new(i32 {})\n",
                    count.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "semaphore_i32_try_acquire" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore handle".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_semaphore_i32_try_acquire(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "semaphore_i32_release" | "semaphore_i32_free" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore handle".into()))?;
                let symbol = if name == "semaphore_i32_release" {
                    "saq_semaphore_i32_release"
                } else {
                    "saq_semaphore_i32_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", handle.operand));
                Ok(Value::unit())
            }
            "semaphore_i32_count" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing semaphore handle".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i32 @saq_semaphore_i32_count(i64 {})\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "mpsc_i32_new" => {
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @saq_mpsc_i32_new()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::U64,
                })
            }
            "mpsc_i32_send" => {
                let channel = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing channel handle".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing channel value".into()))?;
                let status = self.new_temp();
                self.out.push_str(&format!(
                    "  {status} = call i32 @saq_mpsc_i32_send(i64 {}, i32 {})\n",
                    channel.operand, value.operand
                ));
                Ok(Value {
                    operand: status,
                    ty: Ty::I32,
                })
            }
            "mpsc_i32_try_recv" => {
                let channel = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing channel handle".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_mpsc_i32_try_recv(i64 {})\n",
                    channel.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "mpsc_i32_close" | "mpsc_i32_free" => {
                let channel = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing channel handle".into()))?;
                let symbol = if name == "mpsc_i32_close" {
                    "saq_mpsc_i32_close"
                } else {
                    "saq_mpsc_i32_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", channel.operand));
                Ok(Value::unit())
            }
            "assert" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing assert argument".into()))?;
                let ok_label = self.new_label();
                let fail_label = self.new_label();
                self.out.push_str(&format!(
                    "  br i1 {}, label %{ok_label}, label %{fail_label}\n",
                    value.operand
                ));
                self.out.push_str(&format!("{fail_label}:\n"));
                let message = self.string_literal("assertion failed");
                let symbol = if self.options.panic_abort {
                    "saq_panic_abort"
                } else {
                    "saq_panic"
                };
                self.out.push_str(&format!(
                    "  call void @{symbol}(ptr {message})\n  unreachable\n"
                ));
                self.out.push_str(&format!("{ok_label}:\n"));
                self.terminated = false;
                Ok(Value::unit())
            }
            "assert_eq_i32" => {
                let lhs = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing assert argument".into()))?;
                let rhs = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing assert argument".into()))?;
                let condition = self.new_temp();
                self.out.push_str(&format!(
                    "  {condition} = icmp eq i32 {}, {}\n",
                    lhs.operand, rhs.operand
                ));
                let ok_label = self.new_label();
                let fail_label = self.new_label();
                self.out.push_str(&format!(
                    "  br i1 {condition}, label %{ok_label}, label %{fail_label}\n"
                ));
                self.out.push_str(&format!("{fail_label}:\n"));
                let message = self.string_literal("assertion failed");
                let symbol = if self.options.panic_abort {
                    "saq_panic_abort"
                } else {
                    "saq_panic"
                };
                self.out.push_str(&format!(
                    "  call void @{symbol}(ptr {message})\n  unreachable\n"
                ));
                self.out.push_str(&format!("{ok_label}:\n"));
                self.terminated = false;
                Ok(Value::unit())
            }
            "panic" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing panic argument".into()))?;
                let symbol = if self.options.panic_abort {
                    "saq_panic_abort"
                } else {
                    "saq_panic"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(ptr {})\n", value.operand));
                self.out.push_str("  unreachable\n");
                self.terminated = true;
                Ok(Value::unit())
            }
            "alloc" => {
                let size = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing allocation size".into()))?;
                let pointer = self.new_temp();
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = call ptr @saq_alloc(i64 {})\n  {handle} = ptrtoint ptr {pointer} to i64\n",
                    size.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "dealloc" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing allocation handle".into()))?;
                let pointer = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = inttoptr i64 {} to ptr\n  call void @saq_dealloc(ptr {pointer})\n",
                    handle.operand
                ));
                Ok(Value::unit())
            }
            "realloc" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing allocation handle".into()))?;
                let size = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing allocation size".into()))?;
                let pointer = self.new_temp();
                let replacement = self.new_temp();
                let next = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = inttoptr i64 {} to ptr\n  {replacement} = call ptr @saq_realloc(ptr {pointer}, i64 {})\n  {next} = ptrtoint ptr {replacement} to i64\n",
                    handle.operand, size.operand
                ));
                Ok(Value {
                    operand: next,
                    ty: Ty::U64,
                })
            }
            "ptr_store_i32_at" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing base pointer".into()))?;
                let index = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing index".into()))?;
                let value = values
                    .get(2)
                    .ok_or_else(|| CodegenError::Unsupported("missing value".into()))?;
                let pointer = self.new_temp();
                let index64 = self.new_temp();
                let element = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = inttoptr i64 {} to ptr\n  {index64} = sext i32 {} to i64\n  {element} = getelementptr inbounds i32, ptr {pointer}, i64 {index64}\n  store i32 {}, ptr {element}\n",
                    handle.operand, index.operand, value.operand
                ));
                Ok(Value::unit())
            }
            "ptr_load_i32_at" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing base pointer".into()))?;
                let index = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing index".into()))?;
                let pointer = self.new_temp();
                let index64 = self.new_temp();
                let element = self.new_temp();
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = inttoptr i64 {} to ptr\n  {index64} = sext i32 {} to i64\n  {element} = getelementptr inbounds i32, ptr {pointer}, i64 {index64}\n  {value} = load i32, ptr {element}\n",
                    handle.operand, index.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "ptr_store_i32" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing pointer".into()))?;
                let value = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing value".into()))?;
                let pointer = self.new_temp();
                // The builtin is only reachable inside `unsafe`; like Rust's
                // raw-pointer dereference, a null pointer is invalid. Emitting
                // a direct store keeps the access visible to LLVM's inliner,
                // alias analysis and loop vectorizer instead of forcing an
                // opaque runtime call.
                self.out.push_str(&format!(
                    "  {pointer} = inttoptr i64 {} to ptr\n  store i32 {}, ptr {pointer}\n",
                    handle.operand, value.operand
                ));
                Ok(Value::unit())
            }
            "ptr_load_i32" => {
                let handle = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing pointer".into()))?;
                let pointer = self.new_temp();
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {pointer} = inttoptr i64 {} to ptr\n  {value} = load i32, ptr {pointer}\n",
                    handle.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I32,
                })
            }
            "allocator_live_bytes" | "allocator_live_count" => {
                let symbol = if name == "allocator_live_bytes" {
                    "saq_allocator_live_bytes"
                } else {
                    "saq_allocator_live_count"
                };
                let value = self.new_temp();
                self.out
                    .push_str(&format!("  {value} = call i64 @{symbol}()\n"));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "arena_new" => {
                let handle = self.new_temp();
                self.out
                    .push_str(&format!("  {handle} = call i64 @saq_arena_new()\n"));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "arena_alloc" => {
                let arena = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing arena".into()))?;
                let size = values
                    .get(1)
                    .ok_or_else(|| CodegenError::Unsupported("missing allocation size".into()))?;
                let handle = self.new_temp();
                self.out.push_str(&format!(
                    "  {handle} = call i64 @saq_arena_alloc(i64 {}, i64 {})\n",
                    arena.operand, size.operand
                ));
                Ok(Value {
                    operand: handle,
                    ty: Ty::U64,
                })
            }
            "arena_reset" | "arena_free" => {
                let arena = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing arena".into()))?;
                let symbol = if name == "arena_reset" {
                    "saq_arena_reset"
                } else {
                    "saq_arena_free"
                };
                self.out
                    .push_str(&format!("  call void @{symbol}(i64 {})\n", arena.operand));
                Ok(Value::unit())
            }
            "arena_used_bytes" => {
                let arena = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing arena".into()))?;
                let value = self.new_temp();
                self.out.push_str(&format!(
                    "  {value} = call i64 @saq_arena_used_bytes(i64 {})\n",
                    arena.operand
                ));
                Ok(Value {
                    operand: value,
                    ty: Ty::I64,
                })
            }
            "exit" => {
                let value = values
                    .first()
                    .ok_or_else(|| CodegenError::Unsupported("missing exit argument".into()))?;
                self.out
                    .push_str(&format!("  call void @exit(i32 {})\n", value.operand));
                self.out.push_str("  unreachable\n");
                self.terminated = true;
                Ok(Value::unit())
            }
            other => Err(CodegenError::Unsupported(format!("builtin `{other}`"))),
        }
    }

    fn trait_method_names(&self, trait_name: &str) -> Result<Vec<String>, CodegenError> {
        let methods = self.program.trait_methods.get(trait_name).ok_or_else(|| {
            CodegenError::Unsupported(format!(
                "trait `{trait_name}` is not visible to this module"
            ))
        })?;
        Ok(methods.keys().cloned().collect())
    }

    fn vtable_for(
        &mut self,
        traits: &BTreeSet<String>,
        concrete: &Ty,
    ) -> Result<String, CodegenError> {
        let mut expanded = BTreeSet::new();
        for trait_name in traits {
            if let Some(closure) = self.program.trait_supertraits.get(trait_name) {
                expanded.extend(closure.iter().cloned());
            } else {
                expanded.insert(trait_name.clone());
            }
        }
        let traits = &expanded;
        let trait_key = traits
            .iter()
            .map(|name| sanitize(name))
            .collect::<Vec<_>>()
            .join("_");
        let key = format!("{trait_key}.{}", ty_tag(concrete));
        let global = format!("@vtable.{key}");
        if self.vtables.contains_key(&key) {
            return Ok(global);
        }
        let type_name = concrete_type_name(concrete).ok_or_else(|| {
            CodegenError::Unsupported(format!(
                "dynamic dispatch requires a struct concrete type, found `{}`",
                concrete.display()
            ))
        })?;
        let mut methods_by_trait = Vec::new();
        for trait_name in traits {
            methods_by_trait.push((trait_name.clone(), self.trait_method_names(trait_name)?));
        }
        let method_count: usize = methods_by_trait
            .iter()
            .map(|(_, methods)| methods.len())
            .sum();
        let mut entries = vec![format!("ptr inttoptr (i64 {} to ptr)", traits.len())];
        let mut base = 1 + 2 * traits.len();
        for (trait_name, methods) in &methods_by_trait {
            entries.push(format!(
                "ptr inttoptr (i64 {} to ptr)",
                trait_id(trait_name)
            ));
            entries.push(format!("ptr inttoptr (i64 {base} to ptr)"));
            base += methods.len();
        }
        for (trait_name, methods) in &methods_by_trait {
            let exact = format!("{trait_name}|{}", concrete.display());
            let head = format!("{trait_name}|{type_name}");
            let module = self
                .program
                .trait_impl_modules
                .get(&exact)
                .or_else(|| self.program.trait_impl_modules.get(&head))
                .cloned()
                .unwrap_or_else(|| self.program.module.clone());
            for method in methods {
                let method_key =
                    program_method_key(self.program, concrete, method).ok_or_else(|| {
                        CodegenError::Unsupported(format!(
                            "dynamic dispatch for `{}` is missing implementation method `{method}`",
                            concrete.display()
                        ))
                    })?;
                let definition = program_method(self.program, &method_key)
                    .ok_or_else(|| {
                        CodegenError::Unsupported(format!(
                            "dynamic dispatch for `{}` is missing implementation method `{method_key}` in module `{module}`",
                            concrete.display()
                        ))
                    })?;
                let symbol_name = if definition.generic_params.is_empty() {
                    method_key.clone()
                } else {
                    let type_args = generic_type_args(concrete).ok_or_else(|| {
                        CodegenError::Unsupported(format!(
                            "generic impl method `{module}::{method_key}` needs concrete type arguments for `{}`",
                            concrete.display()
                        ))
                    })?;
                    if definition.generic_params.len() != type_args.len() {
                        return Err(CodegenError::Unsupported(format!(
                            "generic impl method `{module}::{method_key}` expects {} type argument(s), found {} for `{}`",
                            definition.generic_params.len(),
                            type_args.len(),
                            concrete.display()
                        )));
                    }
                    if definition.module == self.program.module {
                        specialized_name(&method_key, &type_args)
                    } else {
                        format!(
                            "imported_{}_{}__{}",
                            sanitize(&definition.module),
                            sanitize(&method_key),
                            type_args.iter().map(ty_tag).collect::<Vec<_>>().join("_")
                        )
                    }
                };
                // Specialized external methods are emitted in this module even
                // though their definition module is the dependency.
                let symbol_module = if definition.generic_params.is_empty() {
                    definition.module.clone()
                } else {
                    self.program.module.clone()
                };
                let symbol = symbol(&symbol_module, &symbol_name);
                entries.push(format!("ptr @{symbol}"));
            }
        }
        debug_assert_eq!(entries.len(), 1 + 2 * traits.len() + method_count);
        self.vtable_globals.push(format!(
            "{global} = private unnamed_addr constant [{} x ptr] [{}]",
            entries.len(),
            entries.join(", ")
        ));
        self.vtables.insert(key, global.clone());
        Ok(global)
    }

    fn gen_dynamic_call(
        &mut self,
        trait_name: &str,
        method: &str,
        receiver: &IrExpr,
        args: &[IrExpr],
        result_ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let value = self.gen_expr(receiver)?;
        let pair_ty = "{ ptr, ptr }";
        let data = self.new_temp();
        self.out.push_str(&format!(
            "  {data} = extractvalue {pair_ty} {}, 0\n",
            value.operand
        ));
        let table = self.new_temp();
        self.out.push_str(&format!(
            "  {table} = extractvalue {pair_ty} {}, 1\n",
            value.operand
        ));
        let methods = self.trait_method_names(trait_name)?;
        let method_index = methods
            .iter()
            .position(|candidate| candidate == method)
            .ok_or_else(|| {
                CodegenError::Unsupported(format!("trait `{trait_name}` has no method `{method}`"))
            })?;
        let trait_id = trait_id(trait_name);
        let counter = self.new_temp();
        self.out.push_str(&format!(
            "  {counter} = alloca i64\n  store i64 0, ptr {counter}\n"
        ));
        let count_raw = self.new_temp();
        self.out
            .push_str(&format!("  {count_raw} = load ptr, ptr {table}\n"));
        let count = self.new_temp();
        self.out
            .push_str(&format!("  {count} = ptrtoint ptr {count_raw} to i64\n"));
        let loop_label = self.new_label();
        let check_label = self.new_label();
        let next_label = self.new_label();
        let found_label = self.new_label();
        let missing_label = self.new_label();
        let call_label = self.new_label();
        self.out
            .push_str(&format!("  br label %{loop_label}\n{loop_label}:\n"));
        let index = self.new_temp();
        self.out
            .push_str(&format!("  {index} = load i64, ptr {counter}\n"));
        let done = self.new_temp();
        self.out.push_str(&format!(
            "  {done} = icmp eq i64 {index}, {count}\n  br i1 {done}, label %{missing_label}, label %{check_label}\n{check_label}:\n"
        ));
        let pair = self.new_temp();
        self.out
            .push_str(&format!("  {pair} = mul i64 {index}, 2\n"));
        let pair_slot = self.new_temp();
        self.out
            .push_str(&format!("  {pair_slot} = add i64 {pair}, 1\n"));
        let id_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {id_ptr} = getelementptr ptr, ptr {table}, i64 {pair_slot}\n"
        ));
        let id_raw = self.new_temp();
        self.out
            .push_str(&format!("  {id_raw} = load ptr, ptr {id_ptr}\n"));
        let id = self.new_temp();
        self.out
            .push_str(&format!("  {id} = ptrtoint ptr {id_raw} to i64\n"));
        let matched = self.new_temp();
        self.out.push_str(&format!(
            "  {matched} = icmp eq i64 {id}, {trait_id}\n  br i1 {matched}, label %{found_label}, label %{next_label}\n{next_label}:\n"
        ));
        let next = self.new_temp();
        self.out
            .push_str(&format!("  {next} = add i64 {index}, 1\n"));
        self.out.push_str(&format!(
            "  store i64 {next}, ptr {counter}\n  br label %{loop_label}\n{found_label}:\n"
        ));
        let base_ptr_index = self.new_temp();
        self.out
            .push_str(&format!("  {base_ptr_index} = add i64 {pair_slot}, 1\n"));
        let base_ptr = self.new_temp();
        self.out.push_str(&format!(
            "  {base_ptr} = getelementptr ptr, ptr {table}, i64 {base_ptr_index}\n"
        ));
        let base_raw = self.new_temp();
        self.out
            .push_str(&format!("  {base_raw} = load ptr, ptr {base_ptr}\n"));
        let base = self.new_temp();
        self.out
            .push_str(&format!("  {base} = ptrtoint ptr {base_raw} to i64\n"));
        let slot_index = self.new_temp();
        self.out.push_str(&format!(
            "  {slot_index} = add i64 {base}, {method_index}\n"
        ));
        let slot = self.new_temp();
        self.out.push_str(&format!(
            "  {slot} = getelementptr ptr, ptr {table}, i64 {slot_index}\n"
        ));
        let function = self.new_temp();
        self.out.push_str(&format!(
            "  {function} = load ptr, ptr {slot}\n  br label %{call_label}\n{missing_label}:\n  call void @exit(i32 101)\n  unreachable\n{call_label}:\n"
        ));

        let values = args
            .iter()
            .map(|arg| self.gen_expr(arg))
            .collect::<Result<Vec<_>, _>>()?;
        let mut operands = vec![format!("ptr {data}")];
        for value in &values {
            operands.push(self.typed_operand(value)?);
        }
        let operands = operands.join(", ");
        if *result_ty == Ty::Unit {
            self.out
                .push_str(&format!("  call void {function}({operands})\n"));
            Ok(Value::unit())
        } else {
            let ret = self.llvm_ty(result_ty)?;
            let temp = self.new_temp();
            self.out
                .push_str(&format!("  {temp} = call {ret} {function}({operands})\n"));
            Ok(Value {
                operand: temp,
                ty: result_ty.clone(),
            })
        }
    }

    fn effect_method_names(&self, effect: &str) -> Result<Vec<String>, CodegenError> {
        let methods = self.program.effect_methods.get(effect).ok_or_else(|| {
            CodegenError::Unsupported(format!("effect `{effect}` is not visible to this module"))
        })?;
        Ok(methods.keys().cloned().collect())
    }

    fn effect_vtable_for(&mut self, effect: &str, handler: &Ty) -> Result<String, CodegenError> {
        let key = format!("effect.{}.{}", sanitize(effect), ty_tag(handler));
        let global = format!("@evtable.{key}");
        if self.vtables.contains_key(&key) {
            return Ok(global);
        }
        let methods = self.effect_method_names(effect)?;
        let type_name = concrete_type_name(handler).ok_or_else(|| {
            CodegenError::Unsupported(format!(
                "effect handler must be a struct, found `{}`",
                handler.display()
            ))
        })?;
        let _ = type_name;
        let mut entries = Vec::new();
        for method in &methods {
            let method_key =
                program_method_key(self.program, handler, method).ok_or_else(|| {
                    CodegenError::Unsupported(format!(
                        "effect handler `{}` is missing method `{method}`",
                        handler.display()
                    ))
                })?;
            let symbol = if self.program.methods.contains_key(&method_key) {
                symbol(&self.program.module, &method_key)
            } else if let Some(function) = program_method(self.program, &method_key) {
                symbol(&function.module, &function.name)
            } else {
                return Err(CodegenError::Unsupported(format!(
                    "effect handler `{}` is missing method `{method_key}`",
                    handler.display()
                )));
            };
            entries.push(format!("ptr @{symbol}"));
        }
        self.vtable_globals.push(format!(
            "{global} = private unnamed_addr constant [{} x ptr] [{}]",
            entries.len(),
            entries.join(", ")
        ));
        self.vtables.insert(key, global.clone());
        Ok(global)
    }

    fn gen_effect_call(
        &mut self,
        effect: &str,
        method: &str,
        args: &[IrExpr],
        result_ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let methods = self.effect_method_names(effect)?;
        let index = methods
            .iter()
            .position(|candidate| candidate == method)
            .ok_or_else(|| {
                CodegenError::Unsupported(format!("effect `{effect}` has no operation `{method}`"))
            })?;
        let id = effect_id(effect);
        let values = args
            .iter()
            .map(|arg| self.gen_expr(arg))
            .collect::<Result<Vec<_>, _>>()?;
        let capture = values.len() <= 4
            && values.iter().all(|value| scalar_bits_supported(&value.ty))
            && (*result_ty == Ty::Unit || scalar_bits_supported(result_ty));
        if !capture {
            return self.gen_stacked_effect_call(id, index, &values, result_ty);
        }

        let depth = self.new_temp();
        self.out
            .push_str(&format!("  {depth} = load i32, ptr @saq_effect_depth\n"));
        let matched = self.new_temp();
        self.out.push_str(&format!(
            "  {matched} = call i32 @saq_multishot_matches(i32 {id}, i32 {depth})\n"
        ));
        let condition = self.new_temp();
        self.out
            .push_str(&format!("  {condition} = icmp ne i32 {matched}, 0\n"));
        let capture_label = self.new_label();
        let stacked_label = self.new_label();
        let merge_label = self.new_label();
        self.out.push_str(&format!(
            "  br i1 {condition}, label %{capture_label}, label %{stacked_label}\n{capture_label}:\n"
        ));
        let mut bits = Vec::new();
        for value in &values {
            if value.ty == Ty::Unit {
                bits.push("0".to_string());
            } else {
                bits.push(self.encode_i64(value)?);
            }
        }
        while bits.len() < 4 {
            bits.push("0".to_string());
        }
        let bits_result = self.new_temp();
        self.out.push_str(&format!(
            "  {bits_result} = call i64 @saq_fiber_effect(i32 {index}, i32 {}, i64 {}, i64 {}, i64 {}, i64 {})\n",
            values.len(),
            bits[0],
            bits[1],
            bits[2],
            bits[3]
        ));
        let captured = if *result_ty == Ty::Unit {
            None
        } else {
            Some(self.decode_i64(&bits_result, result_ty)?)
        };
        self.out
            .push_str(&format!("  br label %{merge_label}\n{stacked_label}:\n"));
        let stacked = self.gen_stacked_effect_call(id, index, &values, result_ty)?;
        self.out
            .push_str(&format!("  br label %{merge_label}\n{merge_label}:\n"));
        match captured {
            None => Ok(Value::unit()),
            Some(captured) => {
                let ret = self.llvm_ty(result_ty)?;
                let merged = self.new_temp();
                self.out.push_str(&format!(
                    "  {merged} = phi {ret} [ {captured}, %{capture_label} ], [ {}, %{stacked_label} ]\n",
                    stacked.operand
                ));
                Ok(Value {
                    operand: merged,
                    ty: result_ty.clone(),
                })
            }
        }
    }

    fn gen_stacked_effect_call(
        &mut self,
        id: u32,
        index: usize,
        values: &[Value],
        result_ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let context = self.new_temp();
        self.out.push_str(&format!(
            "  {context} = call ptr @saq_effect_context(i32 {id})\n"
        ));
        let function = self.new_temp();
        self.out.push_str(&format!(
            "  {function} = call ptr @saq_effect_slot(i32 {id}, i32 {index})\n"
        ));
        let mut operands = vec![format!("ptr {context}")];
        for value in values {
            operands.push(self.typed_operand(value)?);
        }
        let operands = operands.join(", ");
        if *result_ty == Ty::Unit {
            self.out
                .push_str(&format!("  call void {function}({operands})\n"));
            Ok(Value::unit())
        } else {
            let ret = self.llvm_ty(result_ty)?;
            let temp = self.new_temp();
            self.out
                .push_str(&format!("  {temp} = call {ret} {function}({operands})\n"));
            Ok(Value {
                operand: temp,
                ty: result_ty.clone(),
            })
        }
    }

    fn gen_handle(
        &mut self,
        effect: &str,
        handler: &IrExpr,
        body: &IrBlock,
        ty: &Ty,
    ) -> Result<Value, CodegenError> {
        let handler_value = self.gen_expr(handler)?;
        let handler_ty = self.llvm_ty(&handler_value.ty)?;
        let context = self.new_temp();
        self.out
            .push_str(&format!("  {context} = alloca {handler_ty}\n"));
        self.out.push_str(&format!(
            "  store {handler_ty} {}, ptr {context}\n",
            handler_value.operand
        ));
        let vtable = self.effect_vtable_for(effect, &handler_value.ty)?;
        let multi_key = format!("{effect}|{}", handler_value.ty.display());
        let multi_head =
            concrete_type_name(&handler_value.ty).map(|name| format!("{effect}|{name}"));
        if self.program.multi_shot_effects.contains(&multi_key)
            || multi_head
                .as_ref()
                .is_some_and(|key| self.program.multi_shot_effects.contains(key))
        {
            return self.gen_multi_handle(effect, handler_value, context, vtable, body, ty);
        }
        let id = effect_id(effect);
        let entry_effect_depth = self.effect_depth;
        self.out.push_str(&format!(
            "  call void @saq_effect_push(i32 {id}, ptr {context}, ptr {vtable})\n"
        ));
        self.effect_depth = entry_effect_depth + 1;
        let result_slot = if *ty == Ty::Unit {
            None
        } else {
            let slot = self.new_temp();
            let llvm_ty = self.llvm_ty(ty)?;
            self.out.push_str(&format!(
                "  {slot} = alloca {llvm_ty}\n  store {llvm_ty} zeroinitializer, ptr {slot}\n"
            ));
            Some((slot, llvm_ty))
        };
        self.terminated = false;
        let body_value = self.emit_block_value(body)?;
        if !self.terminated {
            if let (Some((slot, llvm_ty)), Some(value)) = (&result_slot, body_value) {
                if value.ty != Ty::Unit {
                    self.out.push_str(&format!(
                        "  store {llvm_ty} {}, ptr {slot}\n",
                        value.operand
                    ));
                }
            }
            self.out.push_str("  call void @saq_effect_pop()\n");
            self.effect_depth = entry_effect_depth;
        } else {
            // A non-local exit (return/break/continue/`?`) already emitted the
            // necessary pops.  Keep the emitter's logical depth in sync so
            // subsequent code in the enclosing block does not pop twice.
            self.effect_depth = entry_effect_depth;
        }
        self.terminated = false;
        if let Some((slot, llvm_ty)) = result_slot {
            let temp = self.new_temp();
            self.out
                .push_str(&format!("  {temp} = load {llvm_ty}, ptr {slot}\n"));
            Ok(Value {
                operand: temp,
                ty: ty.clone(),
            })
        } else {
            Ok(Value::unit())
        }
    }

    fn gen_multi_handle(
        &mut self,
        effect: &str,
        _handler_value: Value,
        context: String,
        vtable: String,
        body: &IrBlock,
        ty: &Ty,
    ) -> Result<Value, CodegenError> {
        if block_has_return(body) {
            return Err(CodegenError::Unsupported(
                "`return` inside a multi-shot handle body is not supported".into(),
            ));
        }
        let index = self.next_continuation;
        self.next_continuation += 1;
        let body_symbol = format!("__saq_multibody_{index}");
        let dispatch_symbol = format!("__saq_multidispatch_{index}");
        let locals: Vec<(LocalId, (String, Ty))> = self
            .locals
            .iter()
            .map(|(id, value)| (*id, value.clone()))
            .collect();
        let env = self.new_temp();
        self.out.push_str(&format!(
            "  {env} = alloca [{} x ptr]\n",
            locals.len().max(1)
        ));
        for (position, (_, (slot, _))) in locals.iter().enumerate() {
            let slot_ptr = self.new_temp();
            self.out.push_str(&format!(
                "  {slot_ptr} = getelementptr inbounds [{} x ptr], ptr {env}, i64 0, i64 {position}\n",
                locals.len().max(1)
            ));
            self.out
                .push_str(&format!("  store ptr {slot}, ptr {slot_ptr}\n"));
        }
        self.emit_multi_body(body_symbol.clone(), body, &locals)?;
        self.emit_multi_dispatch(dispatch_symbol.clone(), effect)?;
        let depth = self.new_temp();
        self.out
            .push_str(&format!("  {depth} = load i32, ptr @saq_effect_depth\n"));
        let fiber = self.new_temp();
        self.out.push_str(&format!(
            "  {fiber} = call ptr @saq_fiber_new(ptr @{body_symbol}, ptr {env}, ptr @{dispatch_symbol}, i32 {}, i32 {depth})\n",
            effect_id(effect)
        ));
        let result = self.new_temp();
        self.out.push_str(&format!(
            "  {result} = call i64 @saq_fiber_run(ptr {fiber}, ptr {context}, ptr {vtable})\n"
        ));
        self.out
            .push_str(&format!("  call void @saq_fiber_free(ptr {fiber})\n"));
        if *ty == Ty::Unit {
            return Ok(Value::unit());
        }
        let value = self.decode_i64(&result, ty)?;
        Ok(Value {
            operand: value,
            ty: ty.clone(),
        })
    }

    fn emit_multi_body(
        &mut self,
        symbol: String,
        body: &IrBlock,
        locals: &[(LocalId, (String, Ty))],
    ) -> Result<(), CodegenError> {
        let saved_out = std::mem::take(&mut self.out);
        let saved_locals = std::mem::take(&mut self.locals);
        let saved_breaks = std::mem::take(&mut self.break_targets);
        let saved_ret = self.current_ret.take();
        let saved_terminated = self.terminated;
        self.terminated = false;
        let mut declared = BTreeSet::new();
        ir_declared_locals(body, &mut declared);
        let mut function = String::new();
        function.push_str(&format!(
            "define internal i64 @{symbol}(ptr %env, ptr %hctx, ptr %vtable) {{\nentry:\n"
        ));
        let mut new_locals = BTreeMap::new();
        for (position, (id, (_, ty))) in locals.iter().enumerate() {
            let llvm_ty = self.llvm_ty(ty)?;
            if declared.contains(id) {
                let slot = self.new_temp();
                function.push_str(&format!("  {slot} = alloca {llvm_ty}\n"));
                new_locals.insert(*id, (slot, ty.clone()));
            } else {
                let slot_ptr = self.new_temp();
                function.push_str(&format!(
                    "  {slot_ptr} = getelementptr inbounds [{} x ptr], ptr %env, i64 0, i64 {position}\n",
                    locals.len().max(1)
                ));
                let slot = self.new_temp();
                function.push_str(&format!("  {slot} = load ptr, ptr {slot_ptr}\n"));
                new_locals.insert(*id, (slot, ty.clone()));
            }
        }
        self.locals = new_locals;
        self.out = function;
        let value = self.emit_block_value(body)?;
        if !self.terminated {
            match value {
                Some(value) if value.ty != Ty::Unit => {
                    let bits = self.encode_i64(&value)?;
                    self.out.push_str(&format!("  ret i64 {bits}\n"));
                }
                _ => self.out.push_str("  ret i64 0\n"),
            }
        }
        self.out.push_str("}\n\n");
        let function = std::mem::take(&mut self.out);
        self.deferred_functions.push(function);
        self.out = saved_out;
        self.locals = saved_locals;
        self.break_targets = saved_breaks;
        self.current_ret = saved_ret;
        self.terminated = saved_terminated;
        Ok(())
    }

    fn emit_multi_dispatch(&mut self, symbol: String, effect: &str) -> Result<(), CodegenError> {
        let methods = self.effect_method_names(effect)?;
        let signatures = methods
            .iter()
            .map(|method| {
                self.program
                    .effect_methods
                    .get(effect)
                    .and_then(|table| table.get(method))
                    .cloned()
                    .ok_or_else(|| {
                        CodegenError::Unsupported(format!(
                            "missing effect method signature for `{effect}::{method}`"
                        ))
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (method, signature) in methods.iter().zip(&signatures) {
            if signature.params.len() > 4 {
                return Err(CodegenError::Unsupported(format!(
                    "multi-shot effect `{effect}::{method}` has more than four parameters"
                )));
            }
        }
        let saved_out = std::mem::take(&mut self.out);
        self.out.push_str(&format!(
            "define internal i64 @{symbol}(ptr %fiber, ptr %hctx, ptr %vtable) {{\nentry:\n  %op = call i32 @saq_fiber_op(ptr %fiber)\n  switch i32 %op, label %bad [\n"
        ));
        for (index, _) in methods.iter().enumerate() {
            self.out
                .push_str(&format!("    i32 {index}, label %op{index}\n"));
        }
        self.out
            .push_str("  ]\nbad:\n  call void @exit(i32 104)\n  unreachable\n");
        for (index, (method, signature)) in methods.iter().zip(&signatures).enumerate() {
            let _ = method;
            self.out.push_str(&format!("op{index}:\n"));
            let params = signature.params.iter().collect::<Vec<_>>();
            let mut operands = vec!["ptr %hctx".to_string()];
            for (position, ty) in params.iter().enumerate() {
                let bits = self.new_temp();
                self.out.push_str(&format!(
                    "  {bits} = call i64 @saq_fiber_arg(ptr %fiber, i32 {position})\n"
                ));
                let value = if matches!(ty, Ty::Unit) {
                    "0".to_string()
                } else {
                    self.decode_i64(&bits, ty)?
                };
                let llvm_ty = self.llvm_ty(ty)?;
                operands.push(format!("{llvm_ty} {value}"));
            }
            let slot = self.new_temp();
            self.out.push_str(&format!(
                "  {slot} = getelementptr ptr, ptr %vtable, i64 {index}\n"
            ));
            let function = self.new_temp();
            self.out
                .push_str(&format!("  {function} = load ptr, ptr {slot}\n"));
            let operands = operands.join(", ");
            if signature.ret == Ty::Unit {
                self.out.push_str(&format!(
                    "  call void {function}({operands})\n  ret i64 0\n"
                ));
            } else {
                let ret_ty = self.llvm_ty(&signature.ret)?;
                let result = self.new_temp();
                self.out.push_str(&format!(
                    "  {result} = call {ret_ty} {function}({operands})\n"
                ));
                let value = Value {
                    operand: result,
                    ty: signature.ret.clone(),
                };
                let bits = self.encode_i64(&value)?;
                self.out.push_str(&format!("  ret i64 {bits}\n"));
            }
        }
        self.out.push_str("}\n\n");
        let function = std::mem::take(&mut self.out);
        self.deferred_functions.push(function);
        self.out = saved_out;
        Ok(())
    }

    /// A field/index read of a droppable value is a partial move. Clear the
    /// owning local's flag so the whole-struct glue cannot drop the moved field
    /// again. Remaining droppable fields are conservatively not dropped.
    fn place_root_local(&self, expr: &IrExpr) -> Option<LocalId> {
        let mut current = expr;
        loop {
            match &current.kind {
                IrExprKind::Local(id) => break Some(*id),
                IrExprKind::Field { base, .. } | IrExprKind::Index { base, .. } => current = base,
                IrExprKind::Unary {
                    op: UnOp::Deref,
                    expr: inner,
                } => current = inner,
                _ => break None,
            }
        }
    }

    fn place_root_is_owned(&self, expr: &IrExpr) -> bool {
        let Some(root) = self.place_root_local(expr) else {
            return false;
        };
        self.locals
            .get(&root)
            .is_some_and(|(_, ty)| !matches!(ty, Ty::Ref { .. } | Ty::Ptr { .. }))
    }

    /// A moved value can leave a zeroed hole when its destructor is purely
    /// null-checked Box/array/aggregate glue.  This lets the parent local keep
    /// ownership of its other fields instead of clearing the whole drop flag.
    fn can_zero_moved_value(&self, ty: &Ty) -> bool {
        let Some(plan) = self.drop_plan(ty) else {
            return true;
        };
        if plan.method.is_some() {
            return false;
        }
        if plan.boxed.is_some() {
            return true;
        }
        if let Some((_, element)) = plan.array {
            return self.can_zero_moved_value(&element);
        }
        if !plan.fields.is_empty() {
            return plan
                .fields
                .iter()
                .all(|(_, field_ty)| self.can_zero_moved_value(field_ty));
        }
        plan.enum_variants
            .iter()
            .flatten()
            .all(|(_, field_ty)| self.can_zero_moved_value(field_ty))
    }

    /// Drop the sibling fields of a moved field and return true when the
    /// expression is a pure `root.field.field...` path.  This keeps the rest of
    /// an owned aggregate alive when the moved field itself has a custom Drop
    /// impl (and therefore cannot simply be zeroed).
    fn drop_moved_field_siblings(
        &mut self,
        expr: &IrExpr,
        root: LocalId,
        root_slot: &str,
    ) -> Result<bool, CodegenError> {
        let mut steps = Vec::new();
        let mut current = expr;
        loop {
            match &current.kind {
                IrExprKind::Field { base, index, .. } => {
                    steps.push((*index, base.ty.clone()));
                    current = base;
                }
                IrExprKind::Local(id) if *id == root => break,
                _ => return Ok(false),
            }
        }
        steps.reverse();
        let mut slot = root_slot.to_string();
        for (target, base_ty) in steps {
            if self.custom_drop_method(&base_ty).is_some() {
                return Err(CodegenError::Unsupported(
                    "cannot move a field out of a type with a custom Drop impl".into(),
                ));
            }
            let (name, args) = match &base_ty {
                Ty::Struct(name) => (name.as_str(), Vec::new()),
                Ty::Generic(name, args) => (name.as_str(), args.clone()),
                _ => return Ok(false),
            };
            let Some(info) = self.program.structs.get(name).cloned() else {
                return Ok(false);
            };
            let fields = if info.generic_params.is_empty() {
                info.fields.clone()
            } else {
                instantiate_struct_fields(&info, &args)?
            };
            let struct_ty = self.llvm_ty(&base_ty)?;
            for field in &fields {
                if field.index == target {
                    continue;
                }
                if self.drop_plan(&field.ty).is_none() {
                    continue;
                }
                let field_slot = self.new_temp();
                self.out.push_str(&format!(
                    "  {field_slot} = getelementptr inbounds {struct_ty}, ptr {slot}, i32 0, i32 {}\n",
                    field.index
                ));
                self.emit_drop_plan(&field_slot, &field.ty, "null", "-1", 0)?;
            }
            let branch = self.new_temp();
            self.out.push_str(&format!(
                "  {branch} = getelementptr inbounds {struct_ty}, ptr {slot}, i32 0, i32 {target}\n"
            ));
            slot = branch;
        }
        Ok(true)
    }

    /// Moving a droppable field/element out of an owned place transfers
    /// ownership.  Zero nullable fields so the parent drop glue skips them;
    /// otherwise drop the remaining sibling fields and clear the root flag.
    fn clear_moved_place(&mut self, expr: &IrExpr, place: &str) -> Result<(), CodegenError> {
        if self.drop_plan(&expr.ty).is_none() {
            return Ok(());
        }
        if self.place_root_is_owned(expr) && self.can_zero_moved_value(&expr.ty) {
            let ty = self.llvm_ty(&expr.ty)?;
            self.out
                .push_str(&format!("  store {ty} zeroinitializer, ptr {place}\n"));
            return Ok(());
        }
        let Some(root) = self.place_root_local(expr) else {
            return Ok(());
        };
        if self.place_root_is_owned(expr) {
            if let Some((root_slot, _)) = self.locals.get(&root).cloned() {
                if self.drop_moved_field_siblings(expr, root, &root_slot)? {
                    self.sync_set_flag(root, false);
                    if let Some(bit) = self.active_drop_bits.get(&root).copied() {
                        if let Some(flags) = self.active_drop_flags.clone() {
                            self.async_set_flag(&flags, bit, false);
                        }
                    }
                    return Ok(());
                }
            }
        }
        self.sync_set_flag(root, false);
        if let Some(bit) = self.active_drop_bits.get(&root).copied() {
            if let Some(flags) = self.active_drop_flags.clone() {
                self.async_set_flag(&flags, bit, false);
            }
        }
        Ok(())
    }

    fn gen_place(&mut self, expr: &IrExpr) -> Result<String, CodegenError> {
        match &expr.kind {
            IrExprKind::Local(id) => {
                let (slot, _) = self
                    .locals
                    .get(id)
                    .cloned()
                    .ok_or_else(|| CodegenError::Unsupported("unknown local place".into()))?;
                Ok(slot)
            }
            IrExprKind::Field { base, index, .. } => {
                // A generic body can retain a `Param<K>` type on a local
                // expression even after monomorphization; the local slot is the
                // authoritative concrete type.
                let base_ty = match &base.kind {
                    IrExprKind::Local(id) => self
                        .locals
                        .get(id)
                        .map(|(_, ty)| ty.clone())
                        .unwrap_or_else(|| base.ty.clone()),
                    _ => base.ty.clone(),
                };
                let struct_ty = match &base_ty {
                    Ty::Struct(_) | Ty::Generic(_, _) => self.llvm_ty(&base_ty)?,
                    Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => {
                        self.llvm_ty(inner.as_ref())?
                    }
                    _ => {
                        return Err(CodegenError::Unsupported(
                            "field access on a non-struct".into(),
                        ));
                    }
                };
                let base_ptr = match &base_ty {
                    Ty::Struct(_) | Ty::Generic(_, _) => {
                        if matches!(
                            base.kind,
                            IrExprKind::Local(_)
                                | IrExprKind::Field { .. }
                                | IrExprKind::Index { .. }
                                | IrExprKind::Unary {
                                    op: UnOp::Deref,
                                    ..
                                }
                        ) {
                            self.gen_place(base)?
                        } else {
                            let value = self.gen_expr(base)?;
                            let slot = self.new_temp();
                            self.out.push_str(&format!(
                                "  {slot} = alloca {struct_ty}\n  store {struct_ty} {}, ptr {slot}\n",
                                value.operand
                            ));
                            slot
                        }
                    }
                    Ty::Ref { .. } | Ty::Ptr { .. } => self.gen_expr(base)?.operand,
                    _ => {
                        return Err(CodegenError::Unsupported("unsupported field base".into()));
                    }
                };
                let temp = self.new_temp();
                self.out.push_str(&format!(
                    "  {temp} = getelementptr inbounds {struct_ty}, ptr {base_ptr}, i32 0, i32 {index}\n"
                ));
                Ok(temp)
            }
            IrExprKind::Index { base, index } => {
                if let Some((element, array_len)) = slice_layout(self.program, &base.ty) {
                    let slice_ty = self.llvm_ty(&base.ty)?;
                    let value = self.gen_expr(base)?;
                    let slot = self.new_temp();
                    self.out.push_str(&format!(
                        "  {slot} = alloca {slice_ty}\n  store {slice_ty} {}, ptr {slot}\n",
                        value.operand
                    ));
                    let base_ptr_ptr = self.new_temp();
                    let base_ptr = self.new_temp();
                    let start_ptr = self.new_temp();
                    let start = self.new_temp();
                    let end_ptr = self.new_temp();
                    let end = self.new_temp();
                    self.out.push_str(&format!(
                        "  {base_ptr_ptr} = getelementptr inbounds {slice_ty}, ptr {slot}, i32 0, i32 0\n  {base_ptr} = load ptr, ptr {base_ptr_ptr}\n  {start_ptr} = getelementptr inbounds {slice_ty}, ptr {slot}, i32 0, i32 1\n  {start} = load i64, ptr {start_ptr}\n  {end_ptr} = getelementptr inbounds {slice_ty}, ptr {slot}, i32 0, i32 2\n  {end} = load i64, ptr {end_ptr}\n"
                    ));
                    let index_value = self.gen_expr(index)?;
                    let index_bits = self.encode_i64(&index_value)?;
                    let width = self.new_temp();
                    let nonempty = self.new_temp();
                    let in_bounds = self.new_temp();
                    let ok = self.new_temp();
                    let check_label = self.new_label();
                    let fail_label = self.new_label();
                    self.out.push_str(&format!(
                        "  {width} = sub i64 {end}, {start}\n  {nonempty} = icmp ule i64 {start}, {end}\n  {in_bounds} = icmp ult i64 {index_bits}, {width}\n  {ok} = and i1 {nonempty}, {in_bounds}\n  br i1 {ok}, label %{check_label}, label %{fail_label}\n{fail_label}:\n  call void @saq_bounds_fail(i64 {index_bits}, i64 {width})\n  unreachable\n{check_label}:\n"
                    ));
                    self.terminated = false;
                    let absolute = self.new_temp();
                    self.out
                        .push_str(&format!("  {absolute} = add i64 {start}, {index_bits}\n"));
                    let temp = self.new_temp();
                    match array_len {
                        Some(len) => {
                            let array_ty = self.llvm_ty(&Ty::Array(Box::new(element), len))?;
                            self.out.push_str(&format!(
                                "  {temp} = getelementptr inbounds {array_ty}, ptr {base_ptr}, i64 0, i64 {absolute}\n"
                            ));
                        }
                        None => {
                            let element_ty = self.llvm_ty(&element)?;
                            let handle = self.new_temp();
                            let data = self.new_temp();
                            let data_ptr = self.new_temp();
                            self.out.push_str(&format!(
                                "  {handle} = load i64, ptr {base_ptr}\n  {data} = call i64 @saq_vec_data(i64 {handle})\n  {data_ptr} = inttoptr i64 {data} to ptr\n  {temp} = getelementptr inbounds {element_ty}, ptr {data_ptr}, i64 {absolute}\n"
                            ));
                        }
                    }
                    return Ok(temp);
                }
                let Ty::Array(element, len) = &base.ty else {
                    return Err(CodegenError::Unsupported(
                        "indexing a non-array place".into(),
                    ));
                };
                let array_ty = self.llvm_ty(&base.ty)?;
                let _element_ty = self.llvm_ty(element.as_ref())?;
                let base_ptr = self.gen_place(base)?;
                let index_value = self.gen_expr(index)?;

                // Checked indexing: negative and too-large indices trap instead
                // of producing `getelementptr inbounds` poison.  The check is
                // unsigned, so a negative signed index becomes a huge value and
                // fails it.  i128 indices are checked in i128 before truncation
                // so very large values cannot wrap into a valid small index.
                let ok = self.new_temp();
                let index_bits = match &index_value.ty {
                    Ty::I128 | Ty::U128 => {
                        let len_wide = self.new_temp();
                        let wide_ty = self.llvm_ty(&index_value.ty)?;
                        self.out.push_str(&format!(
                            "  {len_wide} = zext i64 {len} to {wide_ty}\n  {ok} = icmp ult {wide_ty} {}, {len_wide}\n",
                            index_value.operand
                        ));
                        let truncated = self.new_temp();
                        self.out.push_str(&format!(
                            "  {truncated} = trunc {wide_ty} {} to i64\n",
                            index_value.operand
                        ));
                        truncated
                    }
                    _ => {
                        let bits = self.encode_i64(&index_value)?;
                        self.out
                            .push_str(&format!("  {ok} = icmp ult i64 {bits}, {len}\n"));
                        bits
                    }
                };
                let check_label = self.new_label();
                let fail_label = self.new_label();
                self.out.push_str(&format!(
                    "  br i1 {ok}, label %{check_label}, label %{fail_label}\n{fail_label}:\n  call void @saq_bounds_fail(i64 {index_bits}, i64 {len})\n  unreachable\n{check_label}:\n"
                ));
                self.terminated = false;
                let temp = self.new_temp();
                self.out.push_str(&format!(
                    "  {temp} = getelementptr inbounds {array_ty}, ptr {base_ptr}, i64 0, i64 {index_bits}\n"
                ));
                Ok(temp)
            }
            IrExprKind::Unary {
                op: UnOp::Deref,
                expr: inner,
            } => Ok(self.gen_expr(inner)?.operand),
            _ => Err(CodegenError::Unsupported(
                "expression is not a place".into(),
            )),
        }
    }

    fn llvm_ty(&self, ty: &Ty) -> Result<String, CodegenError> {
        Ok(match ty {
            Ty::Unit => "i8".to_string(),
            Ty::Bool => "i1".to_string(),
            Ty::I8 | Ty::U8 => "i8".to_string(),
            Ty::I16 | Ty::U16 => "i16".to_string(),
            Ty::I32 | Ty::U32 => "i32".to_string(),
            Ty::I64 | Ty::U64 | Ty::Usize | Ty::Isize => "i64".to_string(),
            Ty::I128 | Ty::U128 => "i128".to_string(),
            Ty::F32 => "float".to_string(),
            Ty::F64 => "double".to_string(),
            Ty::Char => "i32".to_string(),
            Ty::String | Ty::Str => "ptr".to_string(),
            Ty::Array(element, len) => {
                format!("[{len} x {}]", self.llvm_ty(element)?)
            }
            Ty::Dyn { .. } => "{ ptr, ptr }".to_string(),
            Ty::Task(_) => "ptr".to_string(),
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. }
                if matches!(inner.as_ref(), Ty::Dyn { .. }) =>
            {
                "{ ptr, ptr }".to_string()
            }
            Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. } => "ptr".to_string(),
            Ty::Struct(name) => format!("%struct.{}", sanitize(name)),
            Ty::Enum(name) => format!("%enum.{}", sanitize(name)),
            Ty::Generic(name, args) => {
                if name == "Box" {
                    return Ok("ptr".to_string());
                }
                let key = generic_type_key(name, args);
                if self.program.structs.contains_key(name) {
                    format!("%struct.{key}")
                } else if self.program.enums.contains_key(name) {
                    format!("%enum.{key}")
                } else {
                    return Err(CodegenError::Unsupported(format!(
                        "unknown generic type `{name}`"
                    )));
                }
            }
            Ty::Param(name) => {
                return Err(CodegenError::Unsupported(format!(
                    "unresolved type parameter `{name}`"
                )));
            }
            Ty::Never => "void".to_string(),
            Ty::Error => {
                return Err(CodegenError::Unsupported("error type".into()));
            }
        })
    }

    fn llvm_ret_ty(&self, ty: &Ty) -> Result<String, CodegenError> {
        match ty {
            Ty::Unit | Ty::Never => Ok("void".to_string()),
            other => self.llvm_ty(other),
        }
    }

    fn llvm_ty_local(&self, ty: &Ty) -> Result<String, CodegenError> {
        match ty {
            Ty::Unit | Ty::Never => Ok("i8".to_string()),
            other => self.llvm_ty(other),
        }
    }

    fn promote_vararg(&mut self, value: &Value) -> Result<Value, CodegenError> {
        let (instruction, ty) = match value.ty {
            Ty::I8 | Ty::I16 => ("sext", Ty::I32),
            Ty::U8 | Ty::U16 => ("zext", Ty::I32),
            Ty::F32 => ("fpext", Ty::F64),
            _ => return Ok(value.clone()),
        };
        let source = self.llvm_ty(&value.ty)?;
        let target = self.llvm_ty(&ty)?;
        let temp = self.new_temp();
        self.out.push_str(&format!(
            "  {temp} = {instruction} {source} {} to {target}\n",
            value.operand
        ));
        Ok(Value { operand: temp, ty })
    }

    fn typed_operand(&self, value: &Value) -> Result<String, CodegenError> {
        if value.ty == Ty::Unit {
            return Ok("i8 0".to_string());
        }
        Ok(format!("{} {}", self.llvm_ty(&value.ty)?, value.operand))
    }

    fn new_temp(&mut self) -> String {
        let index = self.next_temp;
        self.next_temp += 1;
        format!("%t{index}")
    }

    fn new_label(&mut self) -> String {
        let index = self.next_label;
        self.next_label += 1;
        format!("bb{index}")
    }

    fn string_literal(&mut self, value: &str) -> String {
        let label = format!("@.str.{}", self.strings.len());
        self.strings.push((label.clone(), value.to_string()));
        label
    }
}

struct FunctionResolver {
    definitions: BTreeMap<(String, String), IrFunction>,
    resolved: BTreeMap<String, IrFunction>,
    queue: Vec<IrFunction>,
    local_module: String,
    trait_impl_modules: BTreeMap<String, String>,
    trait_supertraits: BTreeMap<String, BTreeSet<String>>,
    trait_methods: BTreeMap<String, BTreeMap<String, saqima_typeck::FnSig>>,
    trait_assoc_types: BTreeMap<String, Vec<String>>,
    assoc_impls: BTreeMap<String, AssocImpl>,
}

impl FunctionResolver {
    fn definition(&self, name: &str) -> Option<&IrFunction> {
        self.definitions
            .values()
            .find(|function| function.name == name)
    }

    fn method_key(&self, concrete: &Ty, method: &str) -> Option<String> {
        let functions = self.definitions.values().collect::<Vec<_>>();
        method_key_from_functions(concrete, method, &functions)
    }

    fn specialize(
        &mut self,
        module: &str,
        name: &str,
        type_args: &[Ty],
    ) -> Result<String, CodegenError> {
        let specialized_name =
            specialized_function_name(module, name, type_args, &self.local_module);
        if self.resolved.contains_key(&specialized_name)
            || self
                .queue
                .iter()
                .any(|function| function.name == specialized_name)
        {
            return Ok(specialized_name);
        }
        let definition = self
            .definitions
            .get(&(module.to_string(), name.to_string()))
            .cloned()
            .ok_or_else(|| {
                CodegenError::Unsupported(format!(
                    "generic function `{name}` from `{module}` is not defined"
                ))
            })?;
        if definition.generic_params.len() != type_args.len() {
            return Err(CodegenError::Unsupported(format!(
                "generic function `{name}` expects {} type argument(s), found {}",
                definition.generic_params.len(),
                type_args.len()
            )));
        }
        let mut substitution: BTreeMap<String, Ty> = definition
            .generic_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        let snapshot = substitution.clone();
        for (param, concrete) in snapshot {
            if matches!(concrete, Ty::Param(_) | Ty::Error) {
                continue;
            }
            let Some(bounds) = definition.generic_bounds.get(&param) else {
                continue;
            };
            for trait_name in bounds {
                let Some(names) = self.trait_assoc_types.get(trait_name) else {
                    continue;
                };
                for name in names {
                    if let Some(ty) =
                        lookup_assoc_binding(&self.assoc_impls, trait_name, &concrete, name)
                    {
                        substitution.entry(format!("{param}::{name}")).or_insert(ty);
                    }
                }
            }
        }
        let mut specialized =
            substitute_function(&definition, &substitution, specialized_name.clone());
        specialized.module = self.local_module.clone();
        self.queue.push(specialized);
        Ok(specialized_name)
    }
}

/// Name used by the function resolver for a monomorphized generic.
fn specialized_function_name(
    module: &str,
    name: &str,
    type_args: &[Ty],
    local_module: &str,
) -> String {
    if module == local_module {
        specialized_name(name, type_args)
    } else {
        format!(
            "imported_{}_{}__{}",
            sanitize(module),
            sanitize(name),
            type_args.iter().map(ty_tag).collect::<Vec<_>>().join("_")
        )
    }
}

/// Queue monomorphizations of generic `Drop` impls used by async functions.
///
/// Drop glue is emitted outside explicit call resolution, so a generic
/// `impl<T> Drop for Wrapper<T>` would otherwise have no concrete body to link.
/// We scan async locals/parameters/results and nested struct fields, then
/// specialize each matching generic `drop` method for the concrete arguments.
fn seed_drop_specializations(
    program: &IrProgram,
    resolver: &mut FunctionResolver,
) -> Result<(), CodegenError> {
    let mut queue: Vec<Ty> = Vec::new();
    for function in program
        .functions
        .values()
        .chain(program.external_function_bodies.values())
        .chain(program.external_method_bodies.values())
    {
        if !function.is_async {
            continue;
        }
        queue.extend(function.locals.iter().map(|local| local.ty.clone()));
        queue.extend(function.params.iter().map(|param| param.ty.clone()));
        queue.push(function.ret.clone());
    }

    let mut seen = BTreeSet::new();
    while let Some(ty) = queue.pop() {
        if !seen.insert(ty.display()) {
            continue;
        }
        let (head, args) = match &ty {
            Ty::Generic(head, args) => (head.clone(), args.clone()),
            Ty::Struct(head) | Ty::Enum(head) => (head.clone(), Vec::new()),
            _ => continue,
        };
        if args.iter().any(contains_type_param) {
            continue;
        }
        if let Some(info) = program.structs.get(&head) {
            for field in instantiate_struct_fields(info, &args)? {
                queue.push(field.ty);
            }
        }
        let keys: Vec<(String, String)> = resolver
            .definitions
            .iter()
            .filter(|((_, name), function)| {
                name.ends_with("::drop")
                    && !function.generic_params.is_empty()
                    && function.generic_params.len() == args.len()
                    && name.split('<').next() == Some(head.as_str())
            })
            .map(|((module, name), _)| (module.clone(), name.clone()))
            .collect();
        for (module, key) in keys {
            let pattern = key.trim_end_matches("::drop");
            if !program.trait_impls.contains(&format!("Drop|{pattern}")) {
                continue;
            }
            resolver.specialize(&module, &key, &args)?;
        }
    }
    Ok(())
}

fn resolve_program(program: &IrProgram) -> Result<BTreeMap<String, IrFunction>, CodegenError> {
    let mut definitions = BTreeMap::new();
    for function in program.functions.values() {
        definitions.insert(
            (program.module.clone(), function.name.clone()),
            function.clone(),
        );
    }
    for function in program.methods.values() {
        definitions.insert(
            (program.module.clone(), function.name.clone()),
            function.clone(),
        );
    }
    for function in program.external_generic_functions.values() {
        definitions.insert(
            (function.module.clone(), function.name.clone()),
            function.clone(),
        );
    }
    for function in program.external_generic_methods.values() {
        definitions.insert(
            (function.module.clone(), function.name.clone()),
            function.clone(),
        );
    }
    for function in program.external_function_bodies.values() {
        definitions.insert(
            (function.module.clone(), function.name.clone()),
            function.clone(),
        );
    }
    for function in program.external_method_bodies.values() {
        definitions.insert(
            (function.module.clone(), function.name.clone()),
            function.clone(),
        );
    }

    let seeds: Vec<IrFunction> = definitions
        .iter()
        .filter(|((module, _), function)| {
            module == &program.module
                && function.generic_params.is_empty()
                && !function
                    .params
                    .iter()
                    .any(|param| contains_type_param(&param.ty))
                && !contains_type_param(&function.ret)
                && !function
                    .locals
                    .iter()
                    .any(|local| contains_type_param(&local.ty))
        })
        .map(|(_, function)| function.clone())
        .collect();
    let mut resolver = FunctionResolver {
        definitions,
        resolved: BTreeMap::new(),
        queue: seeds,
        local_module: program.module.clone(),
        trait_impl_modules: program.trait_impl_modules.clone(),
        trait_supertraits: program.trait_supertraits.clone(),
        trait_methods: program.trait_methods.clone(),
        trait_assoc_types: program.trait_assoc_types.clone(),
        assoc_impls: program.assoc_impls.clone(),
    };

    seed_drop_specializations(program, &mut resolver)?;
    while let Some(mut function) = resolver.queue.pop() {
        for expr in function
            .requires
            .iter_mut()
            .chain(function.ensures.iter_mut())
        {
            rewrite_expr(expr, &mut resolver)?;
        }
        rewrite_block(&mut function.body, &mut resolver)?;
        resolver.resolved.insert(function.name.clone(), function);
    }
    Ok(resolver.resolved)
}

fn specialize_dyn_coerce(
    resolver: &mut FunctionResolver,
    target_ty: &Ty,
    value_ty: &Ty,
) -> Result<(), CodegenError> {
    let Ty::Ref { inner, .. } = target_ty else {
        return Ok(());
    };
    let Ty::Dyn { traits, .. } = inner.as_ref() else {
        return Ok(());
    };
    let concrete = match value_ty {
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => inner.as_ref(),
        other => other,
    };
    let Some(type_name) = concrete_type_name(concrete) else {
        return Ok(());
    };
    let type_args = generic_type_args(concrete);
    let mut expanded = BTreeSet::new();
    for trait_name in traits {
        if let Some(closure) = resolver.trait_supertraits.get(trait_name) {
            expanded.extend(closure.iter().cloned());
        } else {
            expanded.insert(trait_name.clone());
        }
    }
    for trait_name in expanded {
        let Some(methods) = resolver.trait_methods.get(&trait_name).cloned() else {
            continue;
        };
        let exact = format!("{trait_name}|{}", concrete.display());
        let head = format!("{trait_name}|{type_name}");
        let module = resolver
            .trait_impl_modules
            .get(&exact)
            .or_else(|| resolver.trait_impl_modules.get(&head))
            .cloned()
            .unwrap_or_else(|| resolver.local_module.clone());
        for method in methods.keys() {
            let Some(method_key) = resolver.method_key(concrete, method) else {
                continue;
            };
            let Some(definition) = resolver
                .definitions
                .get(&(module.clone(), method_key.clone()))
                .cloned()
            else {
                continue;
            };
            if definition.generic_params.is_empty() {
                continue;
            }
            let Some(type_args) = &type_args else {
                continue;
            };
            if definition.generic_params.len() != type_args.len() {
                return Err(CodegenError::Unsupported(format!(
                    "generic impl method `{module}::{method_key}` expects {} type argument(s), found {} for `{}`",
                    definition.generic_params.len(),
                    type_args.len(),
                    concrete.display()
                )));
            }
            resolver.specialize(&module, &method_key, type_args)?;
        }
    }
    Ok(())
}

fn rewrite_block(block: &mut IrBlock, resolver: &mut FunctionResolver) -> Result<(), CodegenError> {
    for stmt in &mut block.stmts {
        match stmt {
            IrStmt::Let { init, .. } => {
                if let Some(init) = init {
                    rewrite_expr(init, resolver)?;
                }
            }
            IrStmt::Expr(expr) => rewrite_expr(expr, resolver)?,
            IrStmt::While { cond, body, .. } => {
                rewrite_expr(cond, resolver)?;
                rewrite_block(body, resolver)?;
            }
            IrStmt::Loop { body, .. } => rewrite_block(body, resolver)?,
            IrStmt::For { iter, body, .. } => {
                rewrite_expr(iter, resolver)?;
                rewrite_block(body, resolver)?;
            }
            IrStmt::Return(value) => {
                if let Some(value) = value {
                    rewrite_expr(value, resolver)?;
                }
            }
            IrStmt::Break | IrStmt::Continue => {}
        }
    }
    if let Some(tail) = &mut block.tail {
        rewrite_expr(tail, resolver)?;
    }
    Ok(())
}

fn rewrite_expr(expr: &mut IrExpr, resolver: &mut FunctionResolver) -> Result<(), CodegenError> {
    if let IrExprKind::GenericFunction {
        module,
        name,
        type_args,
    } = &expr.kind
    {
        let specialized = resolver.specialize(module, name, type_args)?;
        expr.kind = IrExprKind::Function(specialized);
        return Ok(());
    }
    match &mut expr.kind {
        IrExprKind::IndirectCall { callee, args } => {
            rewrite_expr(callee, resolver)?;
            for arg in args {
                rewrite_expr(arg, resolver)?;
            }
        }
        IrExprKind::Call {
            module,
            function,
            args,
            type_args,
        } => {
            for arg in &mut *args {
                rewrite_expr(arg, resolver)?;
            }
            if module.is_empty() && function.matches("::").count() == 2 {
                let parts: Vec<&str> = function.split("::").collect();
                if parts.len() == 3 {
                    let trait_name = parts[1];
                    let method = parts[2];
                    if let Some(receiver) = args.first() {
                        if let Some(head) = concrete_type_name(&receiver.ty) {
                            let exact = format!("{trait_name}|{}", receiver.ty.display());
                            let head_key = format!("{trait_name}|{head}");
                            let definition_module = resolver
                                .trait_impl_modules
                                .get(&exact)
                                .cloned()
                                .or_else(|| resolver.trait_impl_modules.get(&head_key).cloned())
                                .unwrap_or_else(|| resolver.local_module.clone());
                            *module = definition_module.clone();
                            let method_key = resolver
                                .method_key(&receiver.ty, method)
                                .unwrap_or_else(|| format!("{head}::{method}"));
                            *function = method_key.clone();
                            // The impl may live in a different module from the
                            // trait or the head type (orphan rules allow either
                            // owner), so trust the definition that was found.
                            let definition_module = resolver
                                .definitions
                                .iter()
                                .find(|((_, name), _)| name == &method_key)
                                .map(|((module, _), _)| module.clone())
                                .unwrap_or(definition_module);
                            let method_is_generic = resolver
                                .definitions
                                .get(&(definition_module.clone(), method_key.clone()))
                                .map(|definition| !definition.generic_params.is_empty())
                                .unwrap_or(false);
                            if method_is_generic {
                                let receiver_args = generic_type_args(&receiver.ty);
                                if let Some(receiver_args) = receiver_args {
                                    let definition_param_count = resolver
                                        .definitions
                                        .get(&(definition_module.clone(), method_key.clone()))
                                        .map(|definition| definition.generic_params.len())
                                        .unwrap_or(0);
                                    if definition_param_count == receiver_args.len() {
                                        let specialized = resolver.specialize(
                                            &definition_module,
                                            &method_key,
                                            &receiver_args,
                                        )?;
                                        *function = specialized;
                                        *module = resolver.local_module.clone();
                                    }
                                }
                            }
                        }
                    }
                }
            } else if !module.is_empty() {
                // A call inside a generic body was typed against the generic
                // impl before monomorphization replaced `T`. Re-select the most
                // specific impl for the now-concrete receiver and refresh the
                // specialization arguments.
                if let Some((key_head, method)) = function.rsplit_once("::") {
                    let key_head = key_head.split('<').next().unwrap_or(key_head);
                    if let Some(receiver) = args.first() {
                        if !contains_type_param(&receiver.ty)
                            && concrete_type_name(&receiver.ty).as_deref() == Some(key_head)
                        {
                            if let Some(resolved) = resolver.method_key(&receiver.ty, method) {
                                if let Some(definition) = resolver.definition(&resolved).cloned() {
                                    *function = resolved;
                                    *module = definition.module.clone();
                                    if definition.generic_params.is_empty() {
                                        type_args.clear();
                                    } else if let Some(receiver_args) =
                                        generic_type_args(&receiver.ty)
                                    {
                                        if receiver_args.len() == definition.generic_params.len() {
                                            *type_args = receiver_args;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else if module.is_empty() {
                // Inherent methods of a generic impl are seeded from a
                // receiver with concrete type arguments. Refresh the method
                // key and monomorphize it with those receiver arguments.
                if let Some((key_head, method)) = function.rsplit_once("::") {
                    let key_head = key_head.split('<').next().unwrap_or(key_head);
                    if let Some(receiver) = args.first() {
                        if !contains_type_param(&receiver.ty)
                            && concrete_type_name(&receiver.ty).as_deref() == Some(key_head)
                        {
                            if let Some(resolved) = resolver.method_key(&receiver.ty, method) {
                                if let Some(definition) = resolver.definition(&resolved).cloned() {
                                    *function = resolved;
                                    if !definition.generic_params.is_empty() {
                                        if let Some(receiver_args) = generic_type_args(&receiver.ty)
                                        {
                                            if receiver_args.len()
                                                == definition.generic_params.len()
                                            {
                                                let specialized = resolver.specialize(
                                                    &definition.module,
                                                    function,
                                                    &receiver_args,
                                                )?;
                                                *function = specialized;
                                                *module = resolver.local_module.clone();
                                            }
                                        }
                                    } else {
                                        *module = definition.module.clone();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !type_args.is_empty() {
                let specialized = resolver.specialize(module, function, type_args)?;
                *function = specialized;
                *module = resolver.local_module.clone();
                type_args.clear();
            }
        }
        IrExprKind::Builtin { args, .. } => {
            for arg in args {
                rewrite_expr(arg, resolver)?;
            }
        }
        IrExprKind::DynamicCall { receiver, args, .. } => {
            rewrite_expr(receiver, resolver)?;
            for arg in args {
                rewrite_expr(arg, resolver)?;
            }
        }
        IrExprKind::DynCoerce { expr: inner, .. } => {
            rewrite_expr(inner, resolver)?;
            specialize_dyn_coerce(resolver, &expr.ty, &inner.ty)?;
        }
        IrExprKind::EffectCall { args, .. } => {
            for arg in args {
                rewrite_expr(arg, resolver)?;
            }
        }
        IrExprKind::HandleEffect { handler, body, .. } => {
            rewrite_expr(handler, resolver)?;
            rewrite_block(body, resolver)?;
        }
        IrExprKind::Binary { lhs, rhs, .. } => {
            rewrite_expr(lhs, resolver)?;
            rewrite_expr(rhs, resolver)?;
        }
        IrExprKind::Unary { expr, .. } => rewrite_expr(expr, resolver)?,
        IrExprKind::Assign { target, value } => {
            rewrite_expr(target, resolver)?;
            rewrite_expr(value, resolver)?;
        }
        IrExprKind::Field { base, .. } => rewrite_expr(base, resolver)?,
        IrExprKind::Index { base, index } => {
            rewrite_expr(base, resolver)?;
            rewrite_expr(index, resolver)?;
        }
        IrExprKind::Array(items) => {
            for item in items {
                rewrite_expr(item, resolver)?;
            }
        }
        IrExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                rewrite_expr(value, resolver)?;
            }
        }
        IrExprKind::EnumInit { fields, .. } => {
            for value in fields {
                rewrite_expr(value, resolver)?;
            }
        }
        IrExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            rewrite_expr(cond, resolver)?;
            rewrite_block(then_block, resolver)?;
            if let Some(else_branch) = else_branch {
                rewrite_expr(else_branch, resolver)?;
            }
        }
        IrExprKind::Match { scrutinee, arms } => {
            rewrite_expr(scrutinee, resolver)?;
            for arm in arms {
                if let Some(guard) = &mut arm.guard {
                    rewrite_expr(guard, resolver)?;
                }
                rewrite_expr(&mut arm.body, resolver)?;
            }
        }
        IrExprKind::Block(block) => rewrite_block(block, resolver)?,
        IrExprKind::Scope { block } | IrExprKind::Process { block } => {
            rewrite_block(block, resolver)?
        }
        IrExprKind::Catch { body, handler, .. } => {
            rewrite_block(body, resolver)?;
            rewrite_block(handler, resolver)?;
        }
        IrExprKind::Cast { expr } => rewrite_expr(expr, resolver)?,
        IrExprKind::Await { expr } | IrExprKind::Try { expr, .. } => rewrite_expr(expr, resolver)?,
        IrExprKind::SpawnTask { call, .. } => rewrite_expr(call, resolver)?,
        IrExprKind::CancelTask { task } => rewrite_expr(task, resolver)?,
        IrExprKind::Resume { value } => rewrite_expr(value, resolver)?,
        IrExprKind::Return(value) => {
            if let Some(value) = value {
                rewrite_expr(value, resolver)?;
            }
        }
        IrExprKind::Unit
        | IrExprKind::Int(_)
        | IrExprKind::Float(_)
        | IrExprKind::Bool(_)
        | IrExprKind::Char(_)
        | IrExprKind::Str(_)
        | IrExprKind::Local(_)
        | IrExprKind::Function(_)
        | IrExprKind::GenericFunction { .. }
        | IrExprKind::Break
        | IrExprKind::Continue
        | IrExprKind::Error => {}
    }
    Ok(())
}

fn generic_type_args(ty: &Ty) -> Option<Vec<Ty>> {
    match ty {
        Ty::Generic(_, args) => Some(args.clone()),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => generic_type_args(inner),
        _ => None,
    }
}

fn strip_refs(ty: &Ty) -> &Ty {
    match ty {
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => strip_refs(inner),
        other => other,
    }
}

fn method_key_from_functions(
    concrete: &Ty,
    method: &str,
    functions: &[&IrFunction],
) -> Option<String> {
    let concrete = strip_refs(concrete);
    let exact = format!("{}::{method}", concrete.display());
    if functions.iter().any(|function| function.name == exact) {
        return Some(exact);
    }
    let head = concrete_type_name(concrete)?;
    let suffix = format!("::{method}");
    let mut best: Option<&IrFunction> = None;
    for function in functions {
        if !function.name.ends_with(&suffix) {
            continue;
        }
        let Some(self_type) = function.params.first().map(|param| strip_refs(&param.ty)) else {
            continue;
        };
        if concrete_type_name(self_type).as_deref() != Some(head.as_str()) {
            continue;
        }
        if !saqima_typeck::impl_covers(self_type, &function.generic_params, concrete, &[]) {
            continue;
        }
        let replace = match best {
            None => true,
            Some(best_function) => {
                let best_type = best_function
                    .params
                    .first()
                    .map(|param| strip_refs(&param.ty))
                    .unwrap_or(&Ty::Error);
                saqima_typeck::impl_covers(
                    best_type,
                    &best_function.generic_params,
                    self_type,
                    &function.generic_params,
                ) && !saqima_typeck::impl_covers(
                    self_type,
                    &function.generic_params,
                    best_type,
                    &best_function.generic_params,
                )
            }
        };
        if replace {
            best = Some(function);
        }
    }
    best.map(|function| function.name.clone())
}

fn program_method_key(program: &IrProgram, concrete: &Ty, method: &str) -> Option<String> {
    let functions = program
        .methods
        .values()
        .chain(program.external_method_bodies.values())
        .chain(program.external_generic_methods.values())
        .collect::<Vec<_>>();
    method_key_from_functions(concrete, method, &functions)
}

fn program_method<'a>(program: &'a IrProgram, key: &str) -> Option<&'a IrFunction> {
    program
        .methods
        .get(key)
        .or_else(|| {
            program
                .external_method_bodies
                .values()
                .find(|function| function.name == key)
        })
        .or_else(|| program.external_generic_methods.get(key))
        .or_else(|| {
            program
                .external_generic_methods
                .values()
                .find(|function| function.name == key)
        })
}

fn concrete_type_name(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Struct(name) | Ty::Enum(name) | Ty::Generic(name, _) => Some(name.clone()),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => concrete_type_name(inner),
        _ => None,
    }
}

fn enum_parts(ty: &Ty) -> Option<(String, Vec<Ty>)> {
    match ty {
        Ty::Enum(name) => Some((name.clone(), Vec::new())),
        Ty::Generic(name, args) => Some((name.clone(), args.clone())),
        _ => None,
    }
}

fn range_layout(program: &IrProgram, ty: &Ty) -> Option<Ty> {
    let Ty::Struct(name) = ty else {
        return None;
    };
    if !name.starts_with("__range_") {
        return None;
    }
    let info = program.structs.get(name)?;
    info.fields.first().map(|field| field.ty.clone())
}

fn slice_layout(program: &IrProgram, ty: &Ty) -> Option<(Ty, Option<usize>)> {
    let Ty::Struct(name) = ty else {
        return None;
    };
    if !name.starts_with("__slice_") {
        return None;
    }
    let info = program.structs.get(name)?;
    let Ty::Ref { inner, .. } = &info.fields.first()?.ty else {
        return None;
    };
    match inner.as_ref() {
        Ty::Array(element, len) => Some(((**element).clone(), Some(*len))),
        Ty::Generic(name, args) if name == "Vec" && args.len() == 1 => {
            Some((args[0].clone(), None))
        }
        _ => None,
    }
}

fn flag_word_count(bits: impl Iterator<Item = u32>, result_bit: Option<u32>) -> usize {
    let count = bits
        .chain(result_bit)
        .max()
        .map_or(0usize, |bit| bit as usize + 1);
    count.div_ceil(32).max(1)
}

fn align_up(value: usize, align: usize) -> usize {
    if align <= 1 {
        value
    } else {
        value.div_ceil(align) * align
    }
}

fn type_size_align(program: &IrProgram, ty: &Ty) -> Result<(usize, usize), CodegenError> {
    Ok(match ty {
        Ty::Unit | Ty::Bool | Ty::I8 | Ty::U8 => (1, 1),
        Ty::I16 | Ty::U16 => (2, 2),
        Ty::I32 | Ty::U32 | Ty::F32 | Ty::Char => (4, 4),
        Ty::I64 | Ty::U64 | Ty::Usize | Ty::Isize | Ty::F64 => (8, 8),
        Ty::I128 | Ty::U128 => (16, 16),
        Ty::Dyn { .. } => (16, 8),
        Ty::Task(_) => (8, 8),
        Ty::String | Ty::Str | Ty::Fn { .. } => (8, 8),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. }
            if matches!(inner.as_ref(), Ty::Dyn { .. }) =>
        {
            (16, 8)
        }
        Ty::Ref { .. } | Ty::Ptr { .. } => (8, 8),
        Ty::Array(element, len) => {
            let (size, align) = type_size_align(program, element)?;
            (align_up(size, align) * len, align)
        }
        Ty::Struct(name) => {
            let (size, align, _) = struct_layout(program, name, &[])?;
            (size, align)
        }
        Ty::Generic(name, args) => {
            if name == "Box" {
                (8, 8)
            } else if program.structs.contains_key(name) {
                let (size, align, _) = struct_layout(program, name, args)?;
                (size, align)
            } else if program.enums.contains_key(name) {
                let (payload, payload_align, _) = enum_payload_layout(program, name, args)?;
                let align = payload_align.max(4);
                let base = if align <= 4 { 8 } else { align };
                (align_up(base + payload.max(1), align), align)
            } else {
                return Err(CodegenError::Unsupported(format!(
                    "unknown generic type `{name}`"
                )));
            }
        }
        Ty::Enum(name) => {
            let (payload, payload_align, _) = enum_payload_layout(program, name, &[])?;
            let align = payload_align.max(4);
            let base = if align <= 4 { 8 } else { align };
            (align_up(base + payload.max(1), align), align)
        }
        Ty::Param(name) => {
            return Err(CodegenError::Unsupported(format!(
                "unresolved type parameter `{name}` in enum payload"
            )));
        }
        Ty::Never | Ty::Error => {
            return Err(CodegenError::Unsupported(
                "invalid enum payload type".into(),
            ));
        }
    })
}

thread_local! {
    static TYPE_LAYOUT_STACK: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

struct TypeLayoutGuard {
    key: String,
}

impl Drop for TypeLayoutGuard {
    fn drop(&mut self) {
        TYPE_LAYOUT_STACK.with(|stack| {
            let mut stack = stack.borrow_mut();
            if let Some(position) = stack.iter().rposition(|key| key == &self.key) {
                stack.truncate(position);
            }
        });
    }
}

fn enter_type_layout(kind: &str, name: &str, args: &[Ty]) -> Result<TypeLayoutGuard, CodegenError> {
    let rendered = args.iter().map(Ty::display).collect::<Vec<_>>().join(",");
    let key = format!("{kind}:{name}<{rendered}>");
    let entered = TYPE_LAYOUT_STACK.with(|stack| {
        let mut stack = stack.borrow_mut();
        if stack.iter().any(|existing| existing == &key) {
            false
        } else {
            stack.push(key.clone());
            true
        }
    });
    if !entered {
        return Err(CodegenError::Unsupported(format!(
            "direct recursive {kind} `{name}`; wrap the field in `Box<{name}>`"
        )));
    }
    Ok(TypeLayoutGuard { key })
}

fn struct_layout(
    program: &IrProgram,
    name: &str,
    args: &[Ty],
) -> Result<(usize, usize, Vec<usize>), CodegenError> {
    let _guard = enter_type_layout("struct", name, args)?;
    let info = program
        .structs
        .get(name)
        .ok_or_else(|| CodegenError::Unsupported(format!("unknown struct `{name}`")))?;
    let fields = if info.generic_params.is_empty() {
        info.fields.clone()
    } else {
        instantiate_struct_fields(info, args)?
    };
    let packed = info.layout == StructLayout::Packed;
    let mut offset = 0usize;
    let mut align = 1usize;
    let mut offsets = Vec::new();
    for field in &fields {
        let (size, field_align) = type_size_align(program, &field.ty)?;
        if !packed {
            offset = align_up(offset, field_align);
        }
        offsets.push(offset);
        offset += size;
        if !packed {
            align = align.max(field_align);
        }
    }
    let size = if packed {
        offset
    } else {
        align_up(offset, align)
    };
    Ok((size, align, offsets))
}

type EnumPayloadLayout = (usize, usize, Vec<Vec<(Ty, usize)>>);

fn enum_payload_layout(
    program: &IrProgram,
    name: &str,
    args: &[Ty],
) -> Result<EnumPayloadLayout, CodegenError> {
    let _guard = enter_type_layout("enum", name, args)?;
    let info = program
        .enums
        .get(name)
        .ok_or_else(|| CodegenError::Unsupported(format!("unknown enum `{name}`")))?;
    let variants = if info.generic_params.is_empty() {
        info.variants.clone()
    } else {
        instantiate_enum_variants(info, args)?
    };
    let mut max_size = 0usize;
    let mut max_align = 1usize;
    let mut layouts = Vec::new();
    for variant in &variants {
        let mut offset = 0usize;
        let mut align = 1usize;
        let mut offsets = Vec::new();
        for field in &variant.fields {
            let (size, field_align) = type_size_align(program, field)?;
            offset = align_up(offset, field_align);
            offsets.push((field.clone(), offset));
            offset += size;
            align = align.max(field_align);
        }
        max_size = max_size.max(offset);
        max_align = max_align.max(align);
        layouts.push(offsets);
    }
    Ok((max_size, max_align, layouts))
}

fn enum_llvm_type(program: &IrProgram, name: &str, args: &[Ty]) -> Result<String, CodegenError> {
    let (payload, payload_align, _) = enum_payload_layout(program, name, args)?;
    let align = payload_align.max(4);
    let (padding, chunk, count) = if align <= 4 {
        (4, "i8", payload.max(1))
    } else if align == 8 {
        (4, "i64", payload.max(1).div_ceil(8))
    } else {
        (12, "i128", payload.max(1).div_ceil(16))
    };
    Ok(format!("{{ i32, [{padding} x i8], [{count} x {chunk}] }}"))
}

fn contains_type_param(ty: &Ty) -> bool {
    match ty {
        Ty::Param(_) => true,
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Array(inner, _) => {
            contains_type_param(inner)
        }
        Ty::Fn { params, ret } => {
            params.iter().any(contains_type_param) || contains_type_param(ret)
        }
        Ty::Generic(_, args) => args.iter().any(contains_type_param),
        _ => false,
    }
}

fn instantiate_struct_fields(
    info: &saqima_typeck::StructInfo,
    args: &[Ty],
) -> Result<Vec<saqima_typeck::FieldInfo>, CodegenError> {
    if info.generic_params.len() != args.len() {
        return Err(CodegenError::Unsupported(format!(
            "struct `{}` expects {} type argument(s), found {}",
            info.name,
            info.generic_params.len(),
            args.len()
        )));
    }
    let substitution: BTreeMap<String, Ty> = info
        .generic_params
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect();
    Ok(info
        .fields
        .iter()
        .map(|field| saqima_typeck::FieldInfo {
            name: field.name.clone(),
            ty: substitute_ty(&field.ty, &substitution),
            index: field.index,
            public: field.public,
        })
        .collect())
}

fn instantiate_enum_variants(
    info: &saqima_typeck::EnumInfo,
    args: &[Ty],
) -> Result<Vec<saqima_typeck::VariantInfo>, CodegenError> {
    if info.generic_params.len() != args.len() {
        return Err(CodegenError::Unsupported(format!(
            "enum `{}` expects {} type argument(s), found {}",
            info.name,
            info.generic_params.len(),
            args.len()
        )));
    }
    let substitution: BTreeMap<String, Ty> = info
        .generic_params
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect();
    Ok(info
        .variants
        .iter()
        .map(|variant| saqima_typeck::VariantInfo {
            name: variant.name.clone(),
            fields: variant
                .fields
                .iter()
                .map(|ty| substitute_ty(ty, &substitution))
                .collect(),
            field_names: variant.field_names.clone(),
        })
        .collect())
}

fn collect_function_types(function: &IrFunction, queue: &mut Vec<Ty>) {
    for param in &function.params {
        queue.push(param.ty.clone());
    }
    queue.push(function.ret.clone());
    for local in &function.locals {
        queue.push(local.ty.clone());
    }
    for expr in function.requires.iter().chain(function.ensures.iter()) {
        collect_expr_types(expr, queue);
    }
    collect_block_types(&function.body, queue);
}

fn collect_block_types(block: &IrBlock, queue: &mut Vec<Ty>) {
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Let { init, .. } => {
                if let Some(init) = init {
                    collect_expr_types(init, queue);
                }
            }
            IrStmt::Expr(expr) => collect_expr_types(expr, queue),
            IrStmt::While { cond, body, .. } => {
                collect_expr_types(cond, queue);
                collect_block_types(body, queue);
            }
            IrStmt::Loop { body, .. } => collect_block_types(body, queue),
            IrStmt::For { iter, body, .. } => {
                collect_expr_types(iter, queue);
                collect_block_types(body, queue);
            }
            IrStmt::Return(value) => {
                if let Some(value) = value {
                    collect_expr_types(value, queue);
                }
            }
            IrStmt::Break | IrStmt::Continue => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_types(tail, queue);
    }
}

fn collect_expr_types(expr: &IrExpr, queue: &mut Vec<Ty>) {
    queue.push(expr.ty.clone());
    match &expr.kind {
        IrExprKind::Call {
            args, type_args, ..
        } => {
            for arg in args {
                collect_expr_types(arg, queue);
            }
            queue.extend(type_args.iter().cloned());
        }
        IrExprKind::GenericFunction { type_args, .. } => {
            queue.extend(type_args.iter().cloned());
        }
        IrExprKind::Builtin { args, .. } => {
            for arg in args {
                collect_expr_types(arg, queue);
            }
        }
        IrExprKind::DynamicCall { receiver, args, .. } => {
            collect_expr_types(receiver, queue);
            for arg in args {
                collect_expr_types(arg, queue);
            }
        }
        IrExprKind::DynCoerce { expr, .. } => collect_expr_types(expr, queue),
        IrExprKind::EffectCall { args, .. } => {
            for arg in args {
                collect_expr_types(arg, queue);
            }
        }
        IrExprKind::HandleEffect { handler, body, .. } => {
            collect_expr_types(handler, queue);
            collect_block_types(body, queue);
        }
        IrExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_types(lhs, queue);
            collect_expr_types(rhs, queue);
        }
        IrExprKind::Unary { expr, .. } => collect_expr_types(expr, queue),
        IrExprKind::Assign { target, value } => {
            collect_expr_types(target, queue);
            collect_expr_types(value, queue);
        }
        IrExprKind::Field { base, .. } => collect_expr_types(base, queue),
        IrExprKind::Index { base, index } => {
            collect_expr_types(base, queue);
            collect_expr_types(index, queue);
        }
        IrExprKind::Array(items) => {
            for item in items {
                collect_expr_types(item, queue);
            }
        }
        IrExprKind::StructInit {
            type_args, fields, ..
        } => {
            queue.extend(type_args.iter().cloned());
            for (_, value) in fields {
                collect_expr_types(value, queue);
            }
        }
        IrExprKind::EnumInit {
            type_args, fields, ..
        } => {
            queue.extend(type_args.iter().cloned());
            for value in fields {
                collect_expr_types(value, queue);
            }
        }
        IrExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            collect_expr_types(cond, queue);
            collect_block_types(then_block, queue);
            if let Some(else_branch) = else_branch {
                collect_expr_types(else_branch, queue);
            }
        }
        IrExprKind::Match { scrutinee, arms } => {
            collect_expr_types(scrutinee, queue);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_expr_types(guard, queue);
                }
                collect_expr_types(&arm.body, queue);
            }
        }
        IrExprKind::Block(block) => collect_block_types(block, queue),
        IrExprKind::Cast { expr } => collect_expr_types(expr, queue),
        IrExprKind::Await { expr } | IrExprKind::Try { expr, .. } => {
            collect_expr_types(expr, queue)
        }
        IrExprKind::SpawnTask { call, result_ty } => {
            collect_expr_types(call, queue);
            queue.push(result_ty.clone());
        }
        IrExprKind::CancelTask { task } => collect_expr_types(task, queue),
        IrExprKind::Resume { value } => collect_expr_types(value, queue),
        IrExprKind::Return(Some(value)) => collect_expr_types(value, queue),
        IrExprKind::Return(None) => {}
        _ => {}
    }
}

fn signature_from_typed(function: &IrFunction) -> saqima_typeck::FnSig {
    saqima_typeck::FnSig {
        module: function.module.clone(),
        name: function.name.clone(),
        params: function
            .params
            .iter()
            .map(|param| param.ty.clone())
            .collect(),
        ret: function.ret.clone(),
        effects: function.effects.clone(),
        lifetime_params: Vec::new(),
        generic_params: function.generic_params.clone(),
        generic_bounds: function.generic_bounds.clone(),
        is_async: function.is_async,
        is_unsafe: function.is_unsafe,
        variadic: false,
        ffi_contract: function.ffi_contract.clone(),
        plugin: function.plugin.clone(),
        is_public: function.is_public,
    }
}

fn substitute_function(
    definition: &IrFunction,
    substitution: &BTreeMap<String, Ty>,
    name: String,
) -> IrFunction {
    let mut function = definition.clone();
    function.name = name;
    function.generic_params.clear();
    function.module = definition.module.clone();
    function.params = definition
        .params
        .iter()
        .map(|param| IrParam {
            name: param.name.clone(),
            ty: substitute_ty(&param.ty, substitution),
        })
        .collect();
    function.ret = substitute_ty(&definition.ret, substitution);
    function.locals = definition
        .locals
        .iter()
        .map(|local| saqima_typeck::LocalInfo {
            id: local.id,
            name: local.name.clone(),
            ty: substitute_ty(&local.ty, substitution),
            mutable: local.mutable,
        })
        .collect();
    function.body = substitute_block(&definition.body, substitution);
    function.requires = definition
        .requires
        .iter()
        .map(|expr| {
            let mut expr = expr.clone();
            substitute_expr(&mut expr, substitution);
            expr
        })
        .collect();
    function.ensures = definition
        .ensures
        .iter()
        .map(|expr| {
            let mut expr = expr.clone();
            substitute_expr(&mut expr, substitution);
            expr
        })
        .collect();
    function
}

fn substitute_block(block: &IrBlock, substitution: &BTreeMap<String, Ty>) -> IrBlock {
    let mut block = block.clone();
    block.ty = substitute_ty(&block.ty, substitution);
    for stmt in &mut block.stmts {
        match stmt {
            IrStmt::Let { init, .. } => {
                if let Some(init) = init {
                    substitute_expr(init, substitution);
                }
            }
            IrStmt::Expr(expr) => substitute_expr(expr, substitution),
            IrStmt::While { cond, body, .. } => {
                substitute_expr(cond, substitution);
                *body = substitute_block(body, substitution);
            }
            IrStmt::Loop { body, .. } => {
                *body = substitute_block(body, substitution);
            }
            IrStmt::For { iter, body, .. } => {
                substitute_expr(iter, substitution);
                *body = substitute_block(body, substitution);
            }
            IrStmt::Return(value) => {
                if let Some(value) = value {
                    substitute_expr(value, substitution);
                }
            }
            IrStmt::Break | IrStmt::Continue => {}
        }
    }
    if let Some(tail) = &mut block.tail {
        substitute_expr(tail, substitution);
    }
    block
}

fn substitute_expr(expr: &mut IrExpr, substitution: &BTreeMap<String, Ty>) {
    expr.ty = substitute_ty(&expr.ty, substitution);
    match &mut expr.kind {
        IrExprKind::Call {
            args, type_args, ..
        } => {
            for arg in args {
                substitute_expr(arg, substitution);
            }
            for ty in type_args.iter_mut() {
                *ty = substitute_ty(ty, substitution);
            }
        }
        IrExprKind::GenericFunction { type_args, .. } => {
            for ty in type_args.iter_mut() {
                *ty = substitute_ty(ty, substitution);
            }
        }
        IrExprKind::Builtin { args, .. } => {
            for arg in args {
                substitute_expr(arg, substitution);
            }
        }
        IrExprKind::DynamicCall { receiver, args, .. } => {
            substitute_expr(receiver, substitution);
            for arg in args {
                substitute_expr(arg, substitution);
            }
        }
        IrExprKind::DynCoerce { expr, .. } => substitute_expr(expr, substitution),
        IrExprKind::EffectCall { args, .. } => {
            for arg in args {
                substitute_expr(arg, substitution);
            }
        }
        IrExprKind::HandleEffect { handler, body, .. } => {
            substitute_expr(handler, substitution);
            *body = substitute_block(body, substitution);
        }
        IrExprKind::Binary { lhs, rhs, .. } => {
            substitute_expr(lhs, substitution);
            substitute_expr(rhs, substitution);
        }
        IrExprKind::Unary { expr, .. } => substitute_expr(expr, substitution),
        IrExprKind::Assign { target, value } => {
            substitute_expr(target, substitution);
            substitute_expr(value, substitution);
        }
        IrExprKind::Field { base, .. } => substitute_expr(base, substitution),
        IrExprKind::Index { base, index } => {
            substitute_expr(base, substitution);
            substitute_expr(index, substitution);
        }
        IrExprKind::Array(items) => {
            for item in items {
                substitute_expr(item, substitution);
            }
        }
        IrExprKind::StructInit {
            type_args, fields, ..
        } => {
            for ty in type_args.iter_mut() {
                *ty = substitute_ty(ty, substitution);
            }
            for (_, value) in fields {
                substitute_expr(value, substitution);
            }
        }
        IrExprKind::EnumInit {
            type_args, fields, ..
        } => {
            for ty in type_args.iter_mut() {
                *ty = substitute_ty(ty, substitution);
            }
            for value in fields {
                substitute_expr(value, substitution);
            }
        }
        IrExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            substitute_expr(cond, substitution);
            *then_block = substitute_block(then_block, substitution);
            if let Some(else_branch) = else_branch {
                substitute_expr(else_branch, substitution);
            }
        }
        IrExprKind::Match { scrutinee, arms } => {
            substitute_expr(scrutinee, substitution);
            for arm in arms {
                if let Some(guard) = &mut arm.guard {
                    substitute_expr(guard, substitution);
                }
                substitute_expr(&mut arm.body, substitution);
            }
        }
        IrExprKind::Block(block) => {
            *block = substitute_block(block, substitution);
        }
        IrExprKind::Cast { expr } => substitute_expr(expr, substitution),
        IrExprKind::Await { expr } | IrExprKind::Try { expr, .. } => {
            substitute_expr(expr, substitution)
        }
        IrExprKind::SpawnTask { call, result_ty } => {
            substitute_expr(call, substitution);
            *result_ty = substitute_ty(result_ty, substitution);
        }
        IrExprKind::CancelTask { task } => substitute_expr(task, substitution),
        IrExprKind::Resume { value } => substitute_expr(value, substitution),
        IrExprKind::Return(Some(value)) => substitute_expr(value, substitution),
        IrExprKind::Return(None) => {}
        _ => {}
    }
}

fn substitute_ty(ty: &Ty, substitution: &BTreeMap<String, Ty>) -> Ty {
    match ty {
        Ty::Param(name) => substitution
            .get(name)
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        Ty::Ref { mutable, inner } => Ty::Ref {
            mutable: *mutable,
            inner: Box::new(substitute_ty(inner, substitution)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_ty(inner, substitution)),
        },
        Ty::Task(inner) => Ty::Task(Box::new(substitute_ty(inner, substitution))),
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|ty| substitute_ty(ty, substitution))
                .collect(),
            ret: Box::new(substitute_ty(ret, substitution)),
        },
        Ty::Generic(name, args) => Ty::Generic(
            name.clone(),
            args.iter()
                .map(|ty| substitute_ty(ty, substitution))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn lookup_assoc_binding(
    assoc_impls: &BTreeMap<String, AssocImpl>,
    trait_name: &str,
    self_ty: &Ty,
    assoc: &str,
) -> Option<Ty> {
    let exact = format!("{trait_name}|{}", self_ty.display());
    if let Some(binding) = assoc_impls.get(&exact) {
        if let Some(ty) = binding.types.get(assoc) {
            let mut substitution = BTreeMap::new();
            unify_ir_pattern(&binding.pattern, self_ty, &mut substitution);
            return Some(substitute_ty(ty, &substitution));
        }
    }
    let Ty::Generic(name, _) = self_ty else {
        return None;
    };
    let head = format!("{trait_name}|{name}");
    let binding = assoc_impls.get(&head)?;
    let ty = binding.types.get(assoc)?;
    let mut substitution = BTreeMap::new();
    unify_ir_pattern(&binding.pattern, self_ty, &mut substitution);
    Some(substitute_ty(ty, &substitution))
}

fn unify_ir_pattern(pattern: &Ty, actual: &Ty, substitution: &mut BTreeMap<String, Ty>) {
    match (pattern, actual) {
        (Ty::Param(name), ty) => {
            substitution
                .entry(name.clone())
                .or_insert_with(|| ty.clone());
        }
        (
            Ty::Ref {
                mutable: expected,
                inner: expected_inner,
                ..
            },
            Ty::Ref {
                mutable: actual_mut,
                inner: actual_inner,
                ..
            },
        ) if expected == actual_mut => unify_ir_pattern(expected_inner, actual_inner, substitution),
        (
            Ty::Ptr {
                mutable: expected,
                inner: expected_inner,
            },
            Ty::Ptr {
                mutable: actual_mut,
                inner: actual_inner,
            },
        ) if expected == actual_mut => unify_ir_pattern(expected_inner, actual_inner, substitution),
        (Ty::Task(expected_inner), Ty::Task(actual_inner)) => {
            unify_ir_pattern(expected_inner, actual_inner, substitution);
        }
        (Ty::Generic(expected, expected_args), Ty::Generic(actual, actual_args))
            if expected == actual && expected_args.len() == actual_args.len() =>
        {
            for (expected, actual) in expected_args.iter().zip(actual_args) {
                unify_ir_pattern(expected, actual, substitution);
            }
        }
        (Ty::Array(expected, expected_len), Ty::Array(actual, actual_len))
            if expected_len == actual_len =>
        {
            unify_ir_pattern(expected, actual, substitution);
        }
        _ => {}
    }
}

fn specialized_name(name: &str, type_args: &[Ty]) -> String {
    format!(
        "{name}__{}",
        type_args.iter().map(ty_tag).collect::<Vec<_>>().join("_")
    )
}

fn ty_tag(ty: &Ty) -> String {
    match ty {
        Ty::Unit => "unit".to_string(),
        Ty::Bool => "bool".to_string(),
        Ty::I8 => "i8".to_string(),
        Ty::I16 => "i16".to_string(),
        Ty::I32 => "i32".to_string(),
        Ty::I64 => "i64".to_string(),
        Ty::I128 => "i128".to_string(),
        Ty::U8 => "u8".to_string(),
        Ty::U16 => "u16".to_string(),
        Ty::U32 => "u32".to_string(),
        Ty::U64 => "u64".to_string(),
        Ty::U128 => "u128".to_string(),
        Ty::Usize => "usize".to_string(),
        Ty::Isize => "isize".to_string(),
        Ty::F32 => "f32".to_string(),
        Ty::F64 => "f64".to_string(),
        Ty::Char => "char".to_string(),
        Ty::String => "string".to_string(),
        Ty::Str => "str".to_string(),
        Ty::Array(element, len) => format!("array{len}_{}", ty_tag(element)),
        Ty::Generic(name, args) => format!(
            "{}_{}",
            sanitize(name),
            args.iter().map(ty_tag).collect::<Vec<_>>().join("_")
        ),
        Ty::Struct(name) | Ty::Enum(name) | Ty::Param(name) => sanitize(name),
        Ty::Ref { mutable, inner, .. } => format!(
            "{}ref_{}",
            if *mutable { "mut_" } else { "" },
            ty_tag(inner)
        ),
        Ty::Ptr { mutable, inner } => format!(
            "{}ptr_{}",
            if *mutable { "mut_" } else { "" },
            ty_tag(inner)
        ),
        Ty::Fn { .. } => "fn".to_string(),
        Ty::Never => "never".to_string(),
        Ty::Dyn { traits, bindings } => {
            let traits = traits
                .iter()
                .map(|name| sanitize(name))
                .collect::<Vec<_>>()
                .join("_");
            let bindings = bindings
                .iter()
                .map(|(name, binding)| format!("{}_{}", sanitize(name), ty_tag(&binding.ty)))
                .collect::<Vec<_>>()
                .join("_");
            if bindings.is_empty() {
                format!("dyn_{traits}")
            } else {
                format!("dyn_{traits}_{bindings}")
            }
        }
        Ty::Task(inner) => format!("task_{}", ty_tag(inner)),
        Ty::Error => "error".to_string(),
    }
}

fn struct_name_args(ty: &Ty) -> Option<(String, Vec<Ty>)> {
    match ty {
        Ty::Struct(name) => Some((name.clone(), Vec::new())),
        Ty::Generic(name, args) => Some((name.clone(), args.clone())),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => struct_name_args(inner),
        _ => None,
    }
}

fn is_signed(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 | Ty::I128 | Ty::Isize
    )
}

fn llvm_float_constant(value: f64, is_f32: bool) -> String {
    let value = if is_f32 { (value as f32) as f64 } else { value };
    format!("0x{:016X}", value.to_bits())
}

fn bit_width(ty: &Ty) -> u32 {
    match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 | Ty::F32 | Ty::Char => 32,
        Ty::I64 | Ty::U64 | Ty::Usize | Ty::Isize | Ty::F64 => 64,
        Ty::I128 | Ty::U128 => 128,
        _ => 0,
    }
}

fn async_has_nested_return(block: &IrBlock, top: bool) -> bool {
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Return(_) => {
                if !top {
                    return true;
                }
            }
            IrStmt::Let { init, .. } => {
                if init.as_ref().is_some_and(expr_has_return) {
                    return true;
                }
            }
            IrStmt::Expr(expr) => {
                if expr_has_return(expr) {
                    return true;
                }
            }
            IrStmt::While { cond, body, .. } => {
                if expr_has_return(cond) || async_has_nested_return(body, false) {
                    return true;
                }
            }
            IrStmt::Loop { body, .. } => {
                if async_has_nested_return(body, false) {
                    return true;
                }
            }
            IrStmt::For { iter, body, .. } => {
                if expr_has_return(iter) || async_has_nested_return(body, false) {
                    return true;
                }
            }
            IrStmt::Break | IrStmt::Continue => {}
        }
    }
    block
        .tail
        .as_ref()
        .is_some_and(|tail| expr_has_return(tail))
}

fn ir_declared_locals(block: &IrBlock, out: &mut BTreeSet<LocalId>) {
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Let { local, .. } => {
                out.insert(*local);
            }
            IrStmt::While { body, .. } | IrStmt::Loop { body, .. } => {
                ir_declared_locals(body, out);
            }
            IrStmt::For { local, body, .. } => {
                out.insert(*local);
                ir_declared_locals(body, out);
            }
            IrStmt::Expr(expr) => ir_declared_expr(expr, out),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        ir_declared_expr(tail, out);
    }
}

fn ir_declared_expr(expr: &IrExpr, out: &mut BTreeSet<LocalId>) {
    match &expr.kind {
        IrExprKind::If {
            then_block,
            else_branch,
            ..
        } => {
            ir_declared_locals(then_block, out);
            if let Some(else_branch) = else_branch {
                ir_declared_expr(else_branch, out);
            }
        }
        IrExprKind::Match { arms, .. } => {
            for arm in arms {
                ir_declared_pattern(&arm.pattern, out);
                ir_declared_expr(&arm.body, out);
            }
        }
        IrExprKind::Block(block) | IrExprKind::HandleEffect { body: block, .. } => {
            ir_declared_locals(block, out);
        }
        _ => {}
    }
}

fn box_get_aliased_locals(block: &IrBlock) -> BTreeSet<LocalId> {
    let mut out = BTreeSet::new();
    box_get_aliases_block(block, &mut out);
    out
}

fn box_get_aliases_block(block: &IrBlock, out: &mut BTreeSet<LocalId>) {
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Let {
                local,
                init: Some(expr),
                ..
            } => {
                if is_box_get(expr) {
                    out.insert(*local);
                }
                box_get_aliases_expr(expr, out);
            }
            IrStmt::Expr(expr) => box_get_aliases_expr(expr, out),
            IrStmt::Return(Some(expr)) => box_get_aliases_expr(expr, out),
            IrStmt::While { cond, body, .. } => {
                box_get_aliases_expr(cond, out);
                box_get_aliases_block(body, out);
            }
            IrStmt::Loop { body } => box_get_aliases_block(body, out),
            IrStmt::For { iter, body, .. } => {
                box_get_aliases_expr(iter, out);
                box_get_aliases_block(body, out);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        box_get_aliases_expr(tail, out);
    }
}

fn box_get_aliases_expr(expr: &IrExpr, out: &mut BTreeSet<LocalId>) {
    match &expr.kind {
        IrExprKind::Block(block) | IrExprKind::Scope { block } => box_get_aliases_block(block, out),
        IrExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            box_get_aliases_expr(cond, out);
            box_get_aliases_block(then_block, out);
            if let Some(else_branch) = else_branch {
                box_get_aliases_expr(else_branch, out);
            }
        }
        IrExprKind::Match { scrutinee, arms } => {
            box_get_aliases_expr(scrutinee, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    box_get_aliases_expr(guard, out);
                }
                box_get_aliases_expr(&arm.body, out);
            }
        }
        IrExprKind::Catch { body, handler, .. } => {
            box_get_aliases_block(body, out);
            box_get_aliases_block(handler, out);
        }
        IrExprKind::Assign { target, value } => {
            if let IrExprKind::Local(id) = &target.kind {
                if is_box_get(value) {
                    out.insert(*id);
                }
            }
            box_get_aliases_expr(value, out);
        }
        IrExprKind::Call { args, .. }
        | IrExprKind::Builtin { args, .. }
        | IrExprKind::EffectCall { args, .. } => {
            for arg in args {
                box_get_aliases_expr(arg, out);
            }
        }
        IrExprKind::IndirectCall { callee, args } => {
            box_get_aliases_expr(callee, out);
            for arg in args {
                box_get_aliases_expr(arg, out);
            }
        }
        IrExprKind::DynamicCall { receiver, args, .. } => {
            box_get_aliases_expr(receiver, out);
            for arg in args {
                box_get_aliases_expr(arg, out);
            }
        }
        IrExprKind::Binary { lhs, rhs, .. } => {
            box_get_aliases_expr(lhs, out);
            box_get_aliases_expr(rhs, out);
        }
        IrExprKind::Unary { expr, .. }
        | IrExprKind::Cast { expr }
        | IrExprKind::Try { expr, .. }
        | IrExprKind::Await { expr }
        | IrExprKind::Field { base: expr, .. } => box_get_aliases_expr(expr, out),
        IrExprKind::Index { base, index, .. } => {
            box_get_aliases_expr(base, out);
            box_get_aliases_expr(index, out);
        }
        IrExprKind::Array(items) => {
            for item in items {
                box_get_aliases_expr(item, out);
            }
        }
        IrExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                box_get_aliases_expr(value, out);
            }
        }
        IrExprKind::EnumInit { fields, .. } => {
            for value in fields {
                box_get_aliases_expr(value, out);
            }
        }
        _ => {}
    }
}

fn is_box_get(expr: &IrExpr) -> bool {
    matches!(&expr.kind, IrExprKind::Builtin { name, .. } if name == "box_get")
}

fn ir_declared_pattern(pattern: &IrPattern, out: &mut BTreeSet<LocalId>) {
    match pattern {
        IrPattern::Binding(id) => {
            out.insert(*id);
        }
        IrPattern::EnumVariant { fields, .. } => {
            for field in fields {
                ir_declared_pattern(field, out);
            }
        }
        IrPattern::Struct { fields, .. } => {
            for (_, field) in fields {
                ir_declared_pattern(field, out);
            }
        }
        IrPattern::Or(alternatives) => {
            for alternative in alternatives {
                ir_declared_pattern(alternative, out);
            }
        }
        IrPattern::Wildcard | IrPattern::Int(_) | IrPattern::Bool(_) => {}
    }
}

fn scalar_bits_supported(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Unit
            | Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::Usize
            | Ty::Isize
            | Ty::F32
            | Ty::F64
            | Ty::Char
            | Ty::String
            | Ty::Str
            | Ty::Ref { .. }
            | Ty::Ptr { .. }
            | Ty::Fn { .. }
    )
}

fn block_has_return(block: &IrBlock) -> bool {
    block.stmts.iter().any(|stmt| match stmt {
        IrStmt::Return(_) => true,
        IrStmt::Let { init, .. } => init.as_ref().is_some_and(expr_has_return),
        IrStmt::Expr(expr) => expr_has_return(expr),
        IrStmt::While { cond, body, .. } => expr_has_return(cond) || block_has_return(body),
        IrStmt::Loop { body, .. } => block_has_return(body),
        IrStmt::For { iter, body, .. } => expr_has_return(iter) || block_has_return(body),
        IrStmt::Break | IrStmt::Continue => false,
    }) || block
        .tail
        .as_ref()
        .is_some_and(|tail| expr_has_return(tail))
}

fn expr_has_return(expr: &IrExpr) -> bool {
    match &expr.kind {
        IrExprKind::Return(_) => true,
        IrExprKind::Call { args, .. }
        | IrExprKind::Builtin { args, .. }
        | IrExprKind::EffectCall { args, .. } => args.iter().any(expr_has_return),
        IrExprKind::DynamicCall { receiver, args, .. } => {
            expr_has_return(receiver) || args.iter().any(expr_has_return)
        }
        IrExprKind::Binary { lhs, rhs, .. } => expr_has_return(lhs) || expr_has_return(rhs),
        IrExprKind::Unary { expr, .. }
        | IrExprKind::Cast { expr }
        | IrExprKind::Await { expr }
        | IrExprKind::Try { expr, .. }
        | IrExprKind::DynCoerce { expr, .. } => expr_has_return(expr),
        IrExprKind::Assign { target, value } => expr_has_return(target) || expr_has_return(value),
        IrExprKind::Field { base, .. } => expr_has_return(base),
        IrExprKind::Index { base, index } => expr_has_return(base) || expr_has_return(index),
        IrExprKind::Array(items) => items.iter().any(expr_has_return),
        IrExprKind::StructInit { fields, .. } => {
            fields.iter().any(|(_, value)| expr_has_return(value))
        }
        IrExprKind::EnumInit { fields, .. } => fields.iter().any(expr_has_return),
        IrExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            expr_has_return(cond)
                || async_has_nested_return(then_block, false)
                || else_branch
                    .as_ref()
                    .is_some_and(|expr| expr_has_return(expr))
        }
        IrExprKind::Match { scrutinee, arms } => {
            expr_has_return(scrutinee)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(expr_has_return) || expr_has_return(&arm.body)
                })
        }
        IrExprKind::Block(block) | IrExprKind::HandleEffect { body: block, .. } => {
            async_has_nested_return(block, false)
        }
        _ => false,
    }
}

fn count_async_awaits(block: &IrBlock) -> usize {
    async_await_kinds(block).len()
}

fn async_await_kinds(block: &IrBlock) -> Vec<bool> {
    let mut kinds = Vec::new();
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Let {
                init: Some(expr), ..
            } => {
                async_await_expr(expr, &mut kinds);
            }
            IrStmt::Expr(expr) => {
                async_await_expr(expr, &mut kinds);
            }
            IrStmt::Return(Some(expr)) => {
                async_await_expr(expr, &mut kinds);
            }
            IrStmt::While { body, .. } | IrStmt::Loop { body } => {
                kinds.extend(async_await_kinds(body));
            }
            IrStmt::For { iter, body, .. } => {
                async_await_expr(iter, &mut kinds);
                kinds.extend(async_await_kinds(body));
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        async_await_expr(tail, &mut kinds);
    }
    kinds
}

fn async_await_expr(expr: &IrExpr, kinds: &mut Vec<bool>) {
    match &expr.kind {
        IrExprKind::Await { expr } if !matches!(expr.ty, Ty::Task(_)) => {
            kinds.push(is_yield_inner(expr));
        }
        IrExprKind::Builtin { name, .. } if name == "timer_sleep_ms" => {
            kinds.push(true);
        }
        IrExprKind::Scope { block } | IrExprKind::Block(block) => {
            kinds.extend(async_await_kinds(block));
        }
        IrExprKind::If {
            then_block,
            else_branch,
            ..
        } => {
            kinds.extend(async_await_kinds(then_block));
            if let Some(else_branch) = else_branch {
                async_await_expr(else_branch, kinds);
            }
        }
        IrExprKind::Match { scrutinee, arms } => {
            async_await_expr(scrutinee, kinds);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    async_await_expr(guard, kinds);
                }
                async_await_expr(&arm.body, kinds);
            }
        }
        IrExprKind::Try { expr, .. } => async_await_expr(expr, kinds),
        IrExprKind::Catch { body, handler, .. } => {
            kinds.extend(async_await_kinds(body));
            kinds.extend(async_await_kinds(handler));
        }
        _ => {}
    }
}

fn async_catches(block: &IrBlock) -> Vec<AsyncCatchInfo> {
    let mut catches = Vec::new();
    async_catches_block(block, &mut catches);
    catches
}

fn async_catches_block(block: &IrBlock, catches: &mut Vec<AsyncCatchInfo>) {
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Let {
                init: Some(expr), ..
            } => async_catches_expr(expr, catches),
            IrStmt::Expr(expr) => async_catches_expr(expr, catches),
            IrStmt::Return(Some(expr)) => async_catches_expr(expr, catches),
            IrStmt::While { body, .. } | IrStmt::Loop { body } => {
                async_catches_block(body, catches);
            }
            IrStmt::For { iter, body, .. } => {
                async_catches_expr(iter, catches);
                async_catches_block(body, catches);
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        async_catches_expr(tail, catches);
    }
}

fn async_catches_expr(expr: &IrExpr, catches: &mut Vec<AsyncCatchInfo>) {
    match &expr.kind {
        IrExprKind::If {
            then_block,
            else_branch,
            ..
        } => {
            async_catches_block(then_block, catches);
            if let Some(else_branch) = else_branch {
                async_catches_expr(else_branch, catches);
            }
        }
        IrExprKind::Match { scrutinee, arms } => {
            async_catches_expr(scrutinee, catches);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    async_catches_expr(guard, catches);
                }
                async_catches_expr(&arm.body, catches);
            }
        }
        IrExprKind::Try { expr, .. } => async_catches_expr(expr, catches),
        IrExprKind::Scope { block } | IrExprKind::Block(block) => {
            async_catches_block(block, catches);
        }
        IrExprKind::Catch {
            body,
            state,
            handler,
            resumable,
            ..
        } => {
            catches.push(AsyncCatchInfo {
                state: *state,
                resumable: *resumable,
            });
            async_catches_block(body, catches);
            async_catches_block(handler, catches);
        }
        _ => {}
    }
}

fn async_slots(block: &IrBlock) -> Vec<AsyncSlotKind> {
    let mut slots = Vec::new();
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Let {
                init: Some(expr), ..
            } => async_slots_expr(expr, &mut slots),
            IrStmt::Expr(expr) => async_slots_expr(expr, &mut slots),
            IrStmt::Return(Some(expr)) => async_slots_expr(expr, &mut slots),
            IrStmt::While { body, .. } | IrStmt::Loop { body } => {
                slots.extend(async_slots(body));
            }
            IrStmt::For { iter, body, .. } => {
                slots.push(AsyncSlotKind::Value(iter.ty.clone()));
                slots.push(AsyncSlotKind::Index);
                slots.extend(async_slots(body));
            }
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        async_slots_expr(tail, &mut slots);
    }
    slots
}

fn async_match_place_ty(ty: &Ty) -> Ty {
    match ty {
        Ty::Ref { inner, .. } => (**inner).clone(),
        other => other.clone(),
    }
}

fn async_slots_expr(expr: &IrExpr, slots: &mut Vec<AsyncSlotKind>) {
    match &expr.kind {
        IrExprKind::If {
            then_block,
            else_branch,
            ..
        } => {
            if !matches!(expr.ty, Ty::Unit | Ty::Never) {
                slots.push(AsyncSlotKind::Value(expr.ty.clone()));
            }
            slots.extend(async_slots(then_block));
            if let Some(else_branch) = else_branch {
                async_slots_expr(else_branch, slots);
            }
        }
        IrExprKind::Match { scrutinee, arms } => {
            slots.push(AsyncSlotKind::Value(async_match_place_ty(&scrutinee.ty)));
            if !matches!(expr.ty, Ty::Unit | Ty::Never) {
                slots.push(AsyncSlotKind::Value(expr.ty.clone()));
            }
            async_slots_expr(scrutinee, slots);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    async_slots_expr(guard, slots);
                }
                async_slots_expr(&arm.body, slots);
            }
        }
        IrExprKind::Scope { block } | IrExprKind::Block(block) => {
            slots.extend(async_slots(block));
        }
        IrExprKind::Try { expr, .. } => async_slots_expr(expr, slots),
        IrExprKind::Catch { body, handler, .. } => {
            slots.extend(async_slots(body));
            slots.extend(async_slots(handler));
        }
        _ => {}
    }
}

fn count_async_scopes(block: &IrBlock) -> usize {
    let mut count = 0;
    for stmt in &block.stmts {
        match stmt {
            IrStmt::Let {
                init: Some(expr), ..
            } => count += count_scopes_expr(expr),
            IrStmt::Expr(expr) => count += count_scopes_expr(expr),
            IrStmt::Return(Some(expr)) => count += count_scopes_expr(expr),
            IrStmt::While { body, .. } | IrStmt::Loop { body } => {
                count += count_async_scopes(body);
            }
            IrStmt::For { body, .. } => count += count_async_scopes(body),
            _ => {}
        }
    }
    if let Some(tail) = &block.tail {
        count += count_scopes_expr(tail);
    }
    count
}

fn count_scopes_expr(expr: &IrExpr) -> usize {
    match &expr.kind {
        IrExprKind::Scope { block } => 1 + count_async_scopes(block),
        IrExprKind::Catch { body, handler, .. } => {
            count_async_scopes(body) + count_async_scopes(handler)
        }
        IrExprKind::Await { expr } | IrExprKind::Try { expr, .. } | IrExprKind::Cast { expr } => {
            count_scopes_expr(expr)
        }
        IrExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            count_scopes_expr(cond)
                + count_async_scopes(then_block)
                + else_branch
                    .as_ref()
                    .map_or(0, |branch| count_scopes_expr(branch))
        }
        IrExprKind::Match { scrutinee, arms } => {
            count_scopes_expr(scrutinee)
                + arms
                    .iter()
                    .map(|arm| {
                        arm.guard.as_ref().map_or(0, count_scopes_expr)
                            + count_scopes_expr(&arm.body)
                    })
                    .sum::<usize>()
        }
        IrExprKind::Block(block) => count_async_scopes(block),
        IrExprKind::Binary { lhs, rhs, .. } => count_scopes_expr(lhs) + count_scopes_expr(rhs),
        IrExprKind::Unary { expr, .. } => count_scopes_expr(expr),
        _ => 0,
    }
}

fn vec_element_type(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Generic(name, args) if name == "Vec" && args.len() == 1 => Some(args[0].clone()),
        Ty::Ref { inner, .. } => match inner.as_ref() {
            Ty::Generic(name, args) if name == "Vec" && args.len() == 1 => Some(args[0].clone()),
            _ => None,
        },
        _ => None,
    }
}

fn is_yield_inner(expr: &IrExpr) -> bool {
    matches!(&expr.kind, IrExprKind::Builtin { name, .. } if name == "yield_now" || name == "timer_park" || name == "task_park" || name == "timer_sleep_ms" || name == "wait_io" || name == "run_blocking")
}

fn is_yield_await(function: &IrFunction, index: usize) -> bool {
    async_await_kinds(&function.body)
        .get(index.saturating_sub(1))
        .copied()
        .unwrap_or(false)
}

fn trait_id(name: &str) -> u32 {
    let hash = saqima_common::hash_bytes(name.as_bytes());
    u32::from_le_bytes([hash[0], hash[1], hash[2], hash[3]]) & 0x7fff_ffff
}

fn dyn_traits(ty: &Ty) -> Option<&BTreeSet<String>> {
    match ty {
        Ty::Dyn { traits, .. } => Some(traits),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => match inner.as_ref() {
            Ty::Dyn { traits, .. } => Some(traits),
            _ => None,
        },
        _ => None,
    }
}

fn effect_id(name: &str) -> u32 {
    let hash = saqima_common::hash_bytes(name.as_bytes());
    u32::from_le_bytes([hash[0], hash[1], hash[2], hash[3]]) & 0x7fff_ffff
}

fn generic_type_key(name: &str, args: &[Ty]) -> String {
    format!(
        "{}__{}",
        sanitize(name),
        args.iter().map(ty_tag).collect::<Vec<_>>().join("_")
    )
}

fn symbol(module: &str, function: &str) -> String {
    if module == "__c" {
        function.to_string()
    } else {
        format!("saq_{}_{}", sanitize(module), sanitize(function))
    }
}

fn ffi_llvm_ty(ty: &Ty) -> Result<String, CodegenError> {
    match ty {
        Ty::I8 | Ty::U8 => Ok("i8".to_string()),
        Ty::I16 | Ty::U16 => Ok("i16".to_string()),
        Ty::I32 | Ty::U32 => Ok("i32".to_string()),
        Ty::I64 | Ty::U64 | Ty::Usize | Ty::Isize => Ok("i64".to_string()),
        Ty::F32 => Ok("float".to_string()),
        Ty::F64 => Ok("double".to_string()),
        Ty::String | Ty::Str | Ty::Ptr { .. } | Ty::Ref { .. } | Ty::Fn { .. } => {
            Ok("ptr".to_string())
        }
        other => Err(CodegenError::Unsupported(format!(
            "type `{}` is not C ABI safe",
            other.display()
        ))),
    }
}

fn sanitize(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if ch.is_ascii() {
            out.push('_');
        } else {
            // Encode non-ASCII identifiers injectively.  The old policy mapped
            // every non-ASCII character to `_`, so `甲` and `乙` both became
            // `_` and produced duplicate LLVM symbols.
            out.push_str(&format!("_u{:x}_", ch as u32));
        }
    }
    out
}

fn escape_debug_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn escape_llvm_string(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match *byte {
            b'"' => out.push_str("\\22"),
            b'\\' => out.push_str("\\5C"),
            b'\n' => out.push_str("\\0A"),
            b'\r' => out.push_str("\\0D"),
            b'\t' => out.push_str("\\09"),
            0x20..=0x7E => out.push(*byte as char),
            other => out.push_str(&format!("\\{other:02X}")),
        }
    }
    out
}

fn saqima_abi_target() -> String {
    // Keep this in sync with saqima-abi's host mapping without adding a
    // dependency from the backend to the compatibility model.
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("aarch64", "macos") => "aarch64-apple-darwin".to_string(),
        ("x86_64", "macos") => "x86_64-apple-darwin".to_string(),
        ("aarch64", "linux") => "aarch64-unknown-linux-gnu".to_string(),
        ("x86_64", "linux") => "x86_64-unknown-linux-gnu".to_string(),
        ("x86_64", "windows") => "x86_64-pc-windows-msvc".to_string(),
        ("aarch64", "windows") => "aarch64-pc-windows-msvc".to_string(),
        _ => "unknown-unknown-unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::process::Command;

    use saqima_parser::parse_module;
    use saqima_typeck::check_module;

    use super::*;

    fn typed(source: &str) -> TypedProgram {
        let parsed = parse_module(source);
        assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
        let checked = check_module(&parsed.module.expect("module"));
        assert!(
            checked.diagnostics.is_empty(),
            "typeck: {:?}",
            checked.diagnostics
        );
        checked.program.expect("typed program")
    }

    fn canonical(source: &str) -> CanonicalModule {
        CanonicalModule::from_typed(&typed(source))
    }

    #[test]
    fn generic_impl_methods_monomorphize_nested_struct_fields() {
        let source = r#"
            module demo;
            struct Vec<T> { ptr: u64 }
            impl<T> Vec<T> {
                fn push(&mut self, value: T) -> bool { vec_push(self.ptr, value) }
                fn get(&self, index: i32) -> T { vec_get(self.ptr, index) }
                fn len(&self) -> i32 { vec_len(self.ptr) as i32 }
            }
            struct Entry<K, V> { key: K, value: V }
            struct Map<K, V> { entries: Vec<Entry<K, V>> }
            fn new_map() -> Map<i32, i32> {
                let entries: Vec<Entry<i32, i32>> = vec_new();
                Map { entries }
            }
            impl<K, V> Map<K, V> {
                fn put(&mut self, key: K, value: V) -> bool {
                    self.entries.push(Entry { key, value })
                }
            }
            fn main() -> i32 {
                let mut map = new_map();
                let _ = map.put(40, 2);
                let entry = map.entries.get(0);
                entry.key + entry.value
            }
        "#;
        let program = typed(source);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("generic-map");
        compile_to_executable(&program, &options(), &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn repr_c_and_packed_struct_layouts_are_explicit() {
        let canonical = canonical(
            "module demo; \
             #[repr(C)] pub struct C { a: u8, b: u32, c: u16 } \
             #[repr(packed)] pub struct P { a: u8, b: u32 } \
             fn main() -> i32 { 0 }",
        );
        let (size, align, offsets) = struct_layout(&canonical.program, "C", &[]).unwrap();
        assert_eq!((size, align, offsets), (12, 4, vec![0, 4, 8]));
        let (size, align, offsets) = struct_layout(&canonical.program, "P", &[]).unwrap();
        assert_eq!((size, align, offsets), (5, 1, vec![0, 1]));

        let packed = typed(
            "module demo; \
             #[repr(packed)] struct P { a: u8, b: u32 } \
             fn main() -> i32 { let p = P { a: 2, b: 40 }; p.a as i32 + p.b as i32 }",
        );
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("packed");
        compile_to_executable(&packed, &options(), &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn timer_primitive_waits_for_the_requested_duration() {
        let program = typed("module demo; async fn main() -> i32 { timer_sleep_ms(120); 42 }");
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("timer");
        compile_to_executable(&program, &options(), &output).unwrap();
        let start = std::time::Instant::now();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
        assert!(start.elapsed() >= std::time::Duration::from_millis(100));
    }

    #[cfg(unix)]
    #[test]
    fn process_lifecycle_reports_exit_codes_and_signals() {
        let source = r#"
            module demo;
            fn main() -> i32 !{Process} {
                let failed = process_spawn("/usr/bin/false", "");
                var status = -1;
                var done = false;
                while !done {
                    let ready = process_try_wait_into(failed, &mut status);
                    if ready != 0 { done = true; }
                }
                let code = process_exit_code(failed);
                let normal_signal = process_termination_signal(failed);
                process_free(failed);

                let sleeper = process_spawn("/bin/sleep", "5");
                let cancel_status = process_cancel(sleeper, 100);
                let running = process_is_running(sleeper);
                let cancel_signal = process_termination_signal(sleeper);
                let canceled_code = process_exit_code(sleeper);
                process_free(sleeper);

                let invalid_cancel = process_cancel(0, 10);
                let invalid_running = process_is_running(0);
                if code == 1
                    && normal_signal == 0
                    && (cancel_status == 143 || cancel_status == 137)
                    && !running
                    && (cancel_signal == 15 || cancel_signal == 9)
                    && canceled_code == -1
                    && invalid_cancel == -1
                    && !invalid_running
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let program = typed(source);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("process-lifecycle");
        compile_to_executable(&program, &options(), &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[cfg(unix)]
    #[test]
    fn process_scope_follows_tasks_and_reaps_late_children() {
        let source = r#"
            module demo;
            async fn late_child() -> i32 !{Process} {
                await yield_now();
                let child = process_spawn("/bin/sleep", "10");
                let pid = process_pid(child);
                var status = -1;
                var done = false;
                while !done {
                    let ready = process_try_wait_into(child, &mut status);
                    if ready != 0 { done = true; }
                }
                let signal = process_termination_signal(child);
                process_free(child);
                if (status == 143 || status == 137) && (signal == 15 || signal == 9) {
                    pid
                } else {
                    0
                }
            }
            async fn main() -> i32 !{Process} {
                let task = process {
                    spawn(late_child())
                };
                let pid = await task;
                if pid > 0 { 42 } else { 1 }
            }
        "#;
        let program = typed(source);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("process-task-scope");
        compile_to_executable(&program, &options(), &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        eprintln!(
            "stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.status.code(), Some(42));
    }

    #[cfg(unix)]
    #[test]
    fn process_scope_cleans_up_on_early_return() {
        let source = r#"
            module demo;
            fn main() -> i32 !{Process} {
                let pid = process {
                    let child = process_spawn("/bin/sleep", "10");
                    let pid = process_pid(child);
                    println_i32(pid);
                    return 42;
                };
                pid
            }
        "#;
        let program = typed(source);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("process-return");
        compile_to_executable(&program, &options(), &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
        let pid: i32 = String::from_utf8_lossy(&result.stdout)
            .trim()
            .parse()
            .expect("child pid");
        let alive = Command::new("sh")
            .arg("-c")
            .arg(format!("kill -0 {pid}"))
            .status()
            .unwrap();
        assert!(!alive.success(), "early return left child {pid} alive");
    }

    #[cfg(unix)]
    #[test]
    fn process_scope_terminates_and_reaps_children_at_block_exit() {
        let source = r#"
            module demo;
            fn main() -> i32 !{Process} {
                let pid = process {
                    let child = process_spawn("/bin/sleep", "30");
                    let pid = process_pid(child);
                    println_i32(pid);
                    0
                };
                if pid == 0 { 42 } else { 1 }
            }
        "#;
        let program = typed(source);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("process-scope");
        compile_to_executable(&program, &options(), &output).unwrap();
        let start = std::time::Instant::now();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
        // Process teardown is quick in isolation, but CI runs this beside many
        // other compiler tests. Keep a generous ceiling that still catches a
        // real hang.
        assert!(start.elapsed() < std::time::Duration::from_secs(60));
        let stdout = String::from_utf8_lossy(&result.stdout);
        let pid: i32 = stdout.trim().parse().expect("child pid");
        assert!(pid > 0);
        let alive = Command::new("sh")
            .arg("-c")
            .arg(format!("kill -0 {pid}"))
            .status()
            .unwrap();
        assert!(!alive.success(), "scope left child {pid} alive");
    }

    #[test]
    fn debug_format_flags_cover_dwarf_split_and_pdb() {
        let mut options = options();
        options.debug_info = true;
        assert_eq!(debug_flags(&options), vec!["-g"]);
        options.debug_format = DebugInfoFormat::SplitDwarf;
        assert_eq!(debug_flags(&options), vec!["-g", "-gsplit-dwarf"]);
        options.debug_format = DebugInfoFormat::Pdb;
        assert_eq!(debug_flags(&options), vec!["-g", "-gcodeview"]);
        options.debug_info = false;
        assert_eq!(debug_flags(&options), vec!["-g0"]);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn pdb_debug_format_is_rejected_off_windows() {
        let dir = tempfile::tempdir().unwrap();
        let mut options = options();
        options.debug_info = true;
        options.debug_format = DebugInfoFormat::Pdb;
        let error = compile_ir_text_to_executable(
            "define i32 @main() { ret i32 0 }",
            &options,
            &dir.path().join("pdb"),
        )
        .unwrap_err();
        assert!(matches!(error, CodegenError::Unsupported(_)), "{error:?}");
    }

    #[test]
    fn pdb_link_arguments_name_the_pdb_file() {
        let args = pdb_link_args(Path::new("/tmp/demo"));
        assert_eq!(args[0], "-Wl,/DEBUG");
        assert!(args[1].contains("/PDB:"));
        assert!(args[1].ends_with("demo.pdb"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn split_dwarf_preserves_a_dwo_and_runs() {
        let program = typed("module demo; fn main() -> i32 { 42 }");
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("split-dwarf");
        let mut options = options();
        options.debug_info = true;
        options.emit_debug_symbols = true;
        options.debug_format = DebugInfoFormat::SplitDwarf;
        options.debug_map = Some(crate::DebugMap {
            file: "split.sqi".to_string(),
            functions: std::collections::BTreeMap::from([(
                "main".to_string(),
                crate::DebugFunction {
                    name: "main".to_string(),
                    line: 1,
                },
            )]),
            ..Default::default()
        });
        compile_to_executable(&program, &options, &output).unwrap();
        assert!(
            output.with_extension("dwo").is_file(),
            "split DWARF did not preserve a .dwo file"
        );
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn split_dwarf_is_rejected_on_non_elf_hosts() {
        let directory = tempfile::tempdir().unwrap();
        let mut options = options();
        options.debug_info = true;
        options.debug_format = DebugInfoFormat::SplitDwarf;
        let error = compile_ir_text_to_executable(
            "define i32 @main() { ret i32 0 }",
            &options,
            &directory.path().join("split"),
        )
        .unwrap_err();
        assert!(matches!(error, CodegenError::Unsupported(_)), "{error:?}");
    }

    fn coff_sections(path: &std::path::Path) -> Vec<String> {
        let bytes = std::fs::read(path).expect("read COFF object");
        assert_eq!(&bytes[0..2], b"\x64\x86", "unexpected COFF machine");
        let count = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
        let optional = u16::from_le_bytes([bytes[16], bytes[17]]) as usize;
        let mut offset = 20 + optional;
        let mut sections = Vec::new();
        for _ in 0..count {
            let name = String::from_utf8_lossy(&bytes[offset..offset + 8])
                .trim_end_matches('\0')
                .to_string();
            sections.push(name);
            offset += 40;
        }
        sections
    }

    fn find_lld_link() -> Option<String> {
        let candidates = [
            std::env::var("SAQ_LLD_LINK").ok(),
            Some("lld-link".to_string()),
            Some("/opt/homebrew/opt/lld@20/bin/lld-link".to_string()),
            Some("/opt/homebrew/opt/lld/bin/lld-link".to_string()),
            Some("/usr/local/opt/lld/bin/lld-link".to_string()),
        ];
        candidates
            .into_iter()
            .flatten()
            .find(|candidate| Command::new(candidate).arg("/?").output().is_ok())
    }

    fn pe_header(path: &std::path::Path) -> (u16, u16) {
        let bytes = std::fs::read(path).expect("read PE");
        assert_eq!(&bytes[0..2], b"MZ");
        let pe = u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
        assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
        let machine = u16::from_le_bytes([bytes[pe + 4], bytes[pe + 5]]);
        let subsystem = u16::from_le_bytes([bytes[pe + 92], bytes[pe + 93]]);
        (machine, subsystem)
    }

    fn options() -> CodegenOptions {
        CodegenOptions {
            opt_level: OptLevel::O0,
            debug_info: false,
            target: "host".to_string(),
            ..CodegenOptions::default()
        }
    }

    fn run(source: &str) -> (i32, String) {
        let program = typed(source);
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("program");
        compile_to_executable(&program, &options(), &output).expect("compile");
        let result = Command::new(&output).output().expect("run");
        (
            result.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&result.stdout).to_string(),
        )
    }

    fn run_with_stderr(
        source: &str,
        options: &CodegenOptions,
    ) -> (std::process::ExitStatus, String) {
        let program = typed(source);
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("program");
        compile_to_executable(&program, options, &output).expect("compile");
        let result = Command::new(&output).output().expect("run");
        (
            result.status,
            String::from_utf8_lossy(&result.stderr).to_string(),
        )
    }

    #[test]
    fn debug_async_state_machine_compiles_at_o0() {
        let source = r#"
            module demo;
            async fn step(value: i32) -> i32 {
                await yield_now();
                value + 1
            }
            async fn pipeline() -> i32 {
                let first = await step(40);
                let second = await step(first);
                second
            }
            fn main() -> i32 {
                pipeline()
            }
            "#;
        let program = typed(source);
        let mut map = crate::DebugMap {
            file: "async.sqi".to_string(),
            functions: std::collections::BTreeMap::new(),
            ..Default::default()
        };
        for (name, line) in [("step", 2), ("pipeline", 6), ("main", 11)] {
            map.functions.insert(
                name.to_string(),
                crate::DebugFunction {
                    name: name.to_string(),
                    line,
                },
            );
        }
        let debug_options = CodegenOptions {
            debug_info: true,
            debug_map: Some(map),
            ..options()
        };
        let ir = emit_llvm_ir(&program, &debug_options).unwrap();
        assert!(ir.contains("DISubprogram(name: \"pipeline::poll\""));
        assert!(ir.contains("DISubprogram(name: \"pipeline::create\""));
        assert!(ir.contains("DICompositeType(tag: DW_TAG_structure_type, name: \"async."));
        assert!(ir.contains("#dbg_declare(ptr %"));
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("async-debug");
        compile_to_executable(&program, &debug_options, &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn statements_use_their_own_source_lines() {
        let program = typed("module demo; fn twice(v: i32) -> i32 { let d = v * 2; d } fn main() -> i32 { let r = twice(21); r }");
        let map = crate::DebugMap {
            file: "statements.sqi".to_string(),
            functions: std::collections::BTreeMap::from([
                (
                    "twice".to_string(),
                    crate::DebugFunction {
                        name: "twice".to_string(),
                        line: 1,
                    },
                ),
                (
                    "main".to_string(),
                    crate::DebugFunction {
                        name: "main".to_string(),
                        line: 1,
                    },
                ),
            ]),
            statements: std::collections::BTreeMap::from([
                ("twice".to_string(), vec![3]),
                ("main".to_string(), vec![5]),
            ]),
            awaits: std::collections::BTreeMap::new(),
        };
        let options = CodegenOptions {
            debug_info: true,
            debug_map: Some(map),
            ..options()
        };
        let ir = emit_llvm_ir(&program, &options).unwrap();
        for line in [3, 5] {
            assert!(
                ir.contains(&format!("!DILocation(line: {line}, column: 0")),
                "missing statement line {line}:
{ir}"
            );
        }
    }

    #[test]
    fn async_awaits_use_distinct_source_locations() {
        let source = r#"
module demo;
async fn step(value: i32) -> i32 {
    await yield_now();
    value + 1
}
async fn pipeline() -> i32 {
    let first = await step(40);
    let second = await step(first);
    second
}
fn main() -> i32 {
    pipeline()
}
"#;
        let program = typed(source);
        let mut map = crate::DebugMap {
            file: "async-lines.sqi".to_string(),
            functions: std::collections::BTreeMap::from([
                (
                    "step".to_string(),
                    crate::DebugFunction {
                        name: "step".to_string(),
                        line: 3,
                    },
                ),
                (
                    "pipeline".to_string(),
                    crate::DebugFunction {
                        name: "pipeline".to_string(),
                        line: 7,
                    },
                ),
                (
                    "main".to_string(),
                    crate::DebugFunction {
                        name: "main".to_string(),
                        line: 12,
                    },
                ),
            ]),
            statements: std::collections::BTreeMap::from([
                ("step".to_string(), vec![4]),
                ("pipeline".to_string(), vec![8, 9, 10]),
            ]),
            awaits: std::collections::BTreeMap::from([
                ("step".to_string(), vec![4]),
                ("pipeline".to_string(), vec![8, 9]),
            ]),
        };
        map.functions
            .entry("step".to_string())
            .or_insert(crate::DebugFunction {
                name: "step".to_string(),
                line: 3,
            });
        let options = CodegenOptions {
            debug_info: true,
            debug_map: Some(map),
            ..options()
        };
        let ir = emit_llvm_ir(&program, &options).unwrap();
        for line in [4, 8, 9] {
            assert!(
                ir.contains(&format!("!DILocation(line: {line}, column: 0")),
                "missing await location line {line}:
{ir}"
            );
        }
        assert!(ir.contains("DISubprogram(name: \"pipeline::poll\""));
    }

    #[test]
    fn debug_info_emits_dwarf_metadata_and_locations() {
        let source = r#"
            module demo;
            fn twice(value: i32) -> i32 {
                let doubled = value * 2;
                doubled
            }
            fn main() -> i32 {
                let result = twice(21);
                result
            }
            "#;
        let program = typed(source);
        let mut map = crate::DebugMap {
            file: "demo.sqi".to_string(),
            functions: std::collections::BTreeMap::new(),
            ..Default::default()
        };
        map.functions.insert(
            "twice".to_string(),
            crate::DebugFunction {
                name: "twice".to_string(),
                line: 3,
            },
        );
        map.functions.insert(
            "main".to_string(),
            crate::DebugFunction {
                name: "main".to_string(),
                line: 7,
            },
        );
        let debug_options = CodegenOptions {
            debug_info: true,
            debug_map: Some(map),
            ..options()
        };
        let ir = emit_llvm_ir(&program, &debug_options).unwrap();
        assert!(ir.contains("!DICompileUnit("));
        assert!(ir.contains("!DISubprogram(name: \"twice\""));
        assert!(ir.contains("!DISubprogram(name: \"main\""));
        assert!(ir.contains("!DILocation(line: 3"));
        assert!(ir.contains("#dbg_declare"));
        assert!(ir.contains("!llvm.dbg.cu"));
        assert!(ir.contains("!llvm.module.flags"));
        assert!(ir.contains("!DIBasicType(name: \"i32\""));

        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("debug");
        compile_ir_text_to_executable(&ir, &debug_options, &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));

        let without_map = emit_llvm_ir(&program, &options()).unwrap();
        assert!(!without_map.contains("DICompileUnit"));
        assert!(!without_map.contains("llvm.dbg.declare"));
    }

    #[test]
    fn canonical_ir_emits_and_runs() {
        let module = canonical(
            r#"
            module demo;
            fn twice(value: i32) -> i32 { value * 2 }
            fn main() -> i32 { twice(21) }
            "#,
        );
        let ir = emit_llvm_ir_from_canonical(&module, &options()).unwrap();
        assert!(ir.contains("define i32 @saq_demo_twice(i32 %arg0)"));
        assert!(ir.contains("call i32 @saq_demo_twice(i32 21)"));

        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("canonical");
        compile_ir_text_to_executable(&ir, &options(), &output).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn canonical_ir_roundtrips_through_json() {
        let module = canonical("module demo; fn main() -> i32 { 7 }");
        let encoded = module.to_json().unwrap();
        let decoded = CanonicalModule::from_json(&encoded).unwrap();
        assert_eq!(module.program, decoded.program);
        let ir = emit_llvm_ir_from_canonical(&decoded, &options()).unwrap();
        assert!(ir.contains("define i32 @main()"));
    }

    #[test]
    fn canonical_ir_rejects_error_nodes() {
        let mut module = canonical("module demo; fn main() -> i32 { 0 }");
        let main = module.program.functions.get_mut("main").unwrap();
        main.body.tail = Some(Box::new(IrExpr {
            kind: IrExprKind::Error,
            ty: Ty::I32,
        }));
        let error = emit_llvm_ir_from_canonical(&module, &options()).unwrap_err();
        assert!(error.to_string().contains("error node"));
    }

    fn canonical_app_calling_lib(declare_external: bool) -> CanonicalModule {
        let mut app = canonical("module demo.app; fn main() -> i32 { 0 }");
        app.module = "demo.app".to_string();
        app.program.module = "demo.app".to_string();
        let main = app.program.functions.get_mut("main").unwrap();
        main.module = "demo.app".to_string();
        main.body.tail = Some(Box::new(IrExpr {
            kind: IrExprKind::Call {
                module: "demo.lib".to_string(),
                function: "add".to_string(),
                args: vec![
                    IrExpr {
                        kind: IrExprKind::Int(40),
                        ty: Ty::I32,
                    },
                    IrExpr {
                        kind: IrExprKind::Int(2),
                        ty: Ty::I32,
                    },
                ],
                type_args: Vec::new(),
            },
            ty: Ty::I32,
        }));
        main.body.ty = Ty::I32;
        if declare_external {
            app.program.externals.insert(
                "add".to_string(),
                saqima_typeck::FnSig {
                    module: "demo.lib".to_string(),
                    name: "add".to_string(),
                    params: vec![Ty::I32, Ty::I32],
                    ret: Ty::I32,
                    effects: BTreeSet::new(),
                    lifetime_params: Vec::new(),
                    generic_params: Vec::new(),
                    generic_bounds: BTreeMap::new(),
                    is_async: false,
                    is_unsafe: false,
                    variadic: false,
                    ffi_contract: None,
                    plugin: None,
                    is_public: true,
                },
            );
        }
        app
    }

    #[test]
    fn links_two_canonical_modules() {
        let lib = canonical(
            r#"
            module demo.lib;
            pub fn add(a: i32, b: i32) -> i32 { a + b }
            "#,
        );
        let app = canonical_app_calling_lib(true);
        let dir = tempfile::tempdir().unwrap();
        let lib_ir = dir.path().join("lib.ll");
        let app_ir = dir.path().join("app.ll");
        let lib_options = CodegenOptions {
            effect_runtime: false,
            task_runtime: false,
            ..options()
        };
        std::fs::write(
            &lib_ir,
            emit_llvm_ir_from_canonical(&lib, &lib_options).unwrap(),
        )
        .unwrap();
        std::fs::write(
            &app_ir,
            emit_llvm_ir_from_canonical(&app, &options()).unwrap(),
        )
        .unwrap();
        let output = dir.path().join("linked");
        link_llvm_ir(&[lib_ir, app_ir], &output, &options()).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn linking_without_an_external_declaration_fails() {
        let app = canonical_app_calling_lib(false);
        let dir = tempfile::tempdir().unwrap();
        let app_ir = dir.path().join("app.ll");
        std::fs::write(
            &app_ir,
            emit_llvm_ir_from_canonical(&app, &options()).unwrap(),
        )
        .unwrap();
        let output = dir.path().join("linked");
        let error = link_llvm_ir(&[app_ir], &output, &options()).unwrap_err();
        assert!(error.to_string().contains("clang"));
    }

    #[test]
    fn emits_a_function() {
        let program = typed(
            r#"
            module demo;
            fn add(a: i32, b: i32) -> i32 { a + b }
            "#,
        );
        let ir = emit_llvm_ir(&program, &options()).unwrap();
        assert!(ir.contains("define i32 @saq_demo_add(i32 %arg0, i32 %arg1)"));
    }

    #[test]
    fn compiles_and_runs_a_constant_main() {
        let (code, stdout) = run("module demo; fn main() -> i32 { 42 }");
        assert_eq!(code, 42);
        assert_eq!(stdout, "");
    }

    #[test]
    fn compiles_function_calls_and_arithmetic() {
        let (code, _) = run(r#"
            module demo;
            fn add(a: i32, b: i32) -> i32 { a + b }
            fn main() -> i32 { add(20, 22) }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_if_and_while() {
        let (code, _) = run(r#"
            module demo;
            fn main() -> i32 {
                var i = 0;
                while i < 10 {
                    if i == 5 { i = i + 2; } else { i = i + 1; }
                }
                i
            }
            "#);
        assert_eq!(code, 10);
    }

    #[test]
    fn compiles_struct_locals_and_fields() {
        let (code, _) = run(r#"
            module demo;
            struct Point {
                x: i32,
                y: i32,
            }
            fn main() -> i32 {
                let p = Point { x: 40, y: 2 };
                p.x + p.y
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_inherent_methods() {
        let (code, _) = run(r#"
            module demo;
            struct Counter { value: i32 }
            impl Counter {
                fn add(&mut self, delta: i32) -> i32 {
                    self.value = self.value + delta;
                    self.value
                }
            }
            fn main() -> i32 {
                var counter = Counter { value: 40 };
                counter.add(2)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_integer_and_enum_matches() {
        let (code, _) = run(r#"
            module demo;
            enum Status { Pending, Done }
            fn main() -> i32 {
                let x = 2;
                let y = match x {
                    1 => 10,
                    2 => 40,
                    _ => 0,
                };
                let status = Status::Done;
                let z = match status {
                    Status::Pending => 0,
                    Status::Done => 2,
                };
                y + z
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_static_trait_dispatch() {
        let (code, _) = run(r#"
            module demo;
            trait Display { fn value(&self) -> i32; }
            struct User { value: i32 }
            impl Display for User {
                fn value(&self) -> i32 { self.value }
            }
            fn main() -> i32 {
                let user = User { value: 42 };
                user.value()
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_for_loops_over_arrays() {
        let (code, _) = run(r#"
            module demo;
            fn main() -> i32 {
                var sum = 0;
                for value in [10, 20, 12] {
                    sum = sum + value;
                }
                sum
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_arrays_and_indexing() {
        let (code, _) = run(r#"
            module demo;
            fn main() -> i32 {
                let values = [10, 20, 12];
                values[0] + values[1] + values[2]
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_try_operator_and_error_propagation() {
        let (code, _) = run(r#"
            module demo;
            enum Res { Ok(i32), Err(i32) }
            fn pass() -> Res { Res::Ok(40) }
            fn fail() -> Res { Res::Err(7) }
            fn run_ok() -> Res {
                let value = pass()?;
                Res::Ok(value + 2)
            }
            fn run_err() -> Res {
                let value = fail()?;
                Res::Ok(value)
            }
            fn main() -> i32 {
                let a = match run_ok() {
                    Res::Ok(value) => value,
                    Res::Err(error) => error,
                };
                let b = match run_err() {
                    Res::Ok(value) => value,
                    Res::Err(error) => error,
                };
                a + b
            }
            "#);
        assert_eq!(code, 49);
    }

    #[test]
    fn compiles_payload_enums_and_bindings() {
        let (code, _) = run(r#"
            module demo;
            enum Maybe { None, Some(i32) }
            fn main() -> i32 {
                let value = Maybe::Some(42);
                match value {
                    Maybe::Some(inner) => inner,
                    Maybe::None => 0,
                }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_assertions_and_panic() {
        let (code, _) =
            run("module demo; fn main() -> i32 { assert(1 == 1); assert_eq_i32(42, 42); 42 }");
        assert_eq!(code, 42);

        let (status, stderr) = run_with_stderr(
            "module demo; fn main() -> i32 { assert(1 == 2); 42 }",
            &options(),
        );
        assert_eq!(status.code(), Some(101));
        assert!(stderr.contains("assertion failed"), "{stderr}");

        let (status, stderr) = run_with_stderr(
            "module demo; fn main() -> i32 { assert_eq_i32(1, 2); 42 }",
            &options(),
        );
        assert_eq!(status.code(), Some(101));
        assert!(stderr.contains("assertion failed"), "{stderr}");

        let mut abort_assert = options();
        abort_assert.panic_abort = true;
        let (status, _) = run_with_stderr(
            "module demo; fn main() -> i32 { assert(false); 42 }",
            &abort_assert,
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(6));
        }

        let (status, stderr) = run_with_stderr(
            "module demo; async fn child() -> i32 { assert(false); 42 } async fn main() -> i32 { let t = spawn(child()); let _ = await t; 42 }",
            &options(),
        );
        assert_eq!(status.code(), Some(101));
        assert!(stderr.contains("assertion failed"), "{stderr}");

        let (status, stderr) = run_with_stderr(
            "module demo; fn main() -> i32 { panic(\"boom\"); 42 }",
            &options(),
        );
        assert_eq!(status.code(), Some(101));
        assert!(stderr.contains("boom"), "{stderr}");

        let mut abort_options = options();
        abort_options.panic_abort = true;
        let (status, stderr) = run_with_stderr(
            "module demo; fn main() -> i32 { panic(\"abort\"); 42 }",
            &abort_options,
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(6));
        }
        assert!(stderr.contains("abort"), "{stderr}");

        let (status, stderr) = run_with_stderr(
            "module demo; async fn main() -> i32 { panic(\"async\") }",
            &options(),
        );
        assert_eq!(status.code(), Some(101));
        assert!(stderr.contains("async"), "{stderr}");

        let (status, stderr) = run_with_stderr(
            "module demo; async fn child() -> i32 { panic(\"child\") } async fn main() -> i32 { let t = spawn(child()); let _ = await t; 42 }",
            &options(),
        );
        assert_eq!(status.code(), Some(101));
        assert!(stderr.contains("child"), "{stderr}");
    }

    fn run_with_options(source: &str, options: &CodegenOptions) -> (i32, String) {
        let program = typed(source);
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("program");
        compile_to_executable(&program, options, &output).expect("compile");
        let result = Command::new(&output).output().expect("run");
        (
            result.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&result.stdout).to_string(),
        )
    }

    #[test]
    fn allocator_tracking_and_reallocation_preserve_contents() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                let block = unsafe { alloc(16) };
                if block == 0 { return 1; }
                unsafe { ptr_store_i32(block, 42); };
                let first_count = allocator_live_count();
                let first_bytes = allocator_live_bytes();
                let grown = unsafe { realloc(block, 32) };
                if grown == 0 { return 2; }
                let value = unsafe { ptr_load_i32(grown) };
                let second_bytes = allocator_live_bytes();
                unsafe { dealloc(grown); };
                let final_count = allocator_live_count();
                let final_bytes = allocator_live_bytes();
                if first_count == 1
                    && first_bytes == 16
                    && value == 42
                    && second_bytes == 32
                    && final_count == 0
                    && final_bytes == 0
                {
                    42
                } else {
                    3
                }
            }
        "#;
        let mut options = options();
        options.allocator.mode = AllocatorMode::Tracking;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn allocator_fail_after_returns_null() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                let first = unsafe { alloc(8) };
                let second = unsafe { alloc(8) };
                let third = unsafe { alloc(8) };
                let failed = first != 0 && second == 0 && third == 0;
                unsafe { dealloc(first); };
                let clean = allocator_live_count() == 0 && allocator_live_bytes() == 0;
                if failed && clean { 42 } else { 1 }
            }
        "#;
        let mut options = options();
        options.allocator = crate::AllocatorOptions {
            mode: AllocatorMode::Tracking,
            fail_after: Some(1),
        };
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn system_allocator_reads_and_writes_without_tracking() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                let block = unsafe { alloc(8) };
                if block == 0 { return 1; }
                unsafe { ptr_store_i32(block, 7); };
                let value = unsafe { ptr_load_i32(block) };
                let untracked = allocator_live_count() == 0 && allocator_live_bytes() == 0;
                unsafe { dealloc(block); };
                if value == 7 && untracked { 42 } else { 2 }
            }
        "#;
        let (code, stdout) = run_with_options(source, &options());
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn pointer_i32_builtins_lower_to_direct_loads_and_stores() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                let block = unsafe { alloc(4) };
                if block == 0 { return 1; }
                unsafe { ptr_store_i32(block, 42); };
                let value = unsafe { ptr_load_i32(block) } as u32;
                unsafe { dealloc(block); };
                if value == 42 { 42 } else { 1 }
            }
        "#;
        let program = typed(source);
        let ir = emit_llvm_ir(&program, &options()).unwrap();
        assert!(
            !ir.contains("call void @saq_ptr_store_i32"),
            "ptr_store_i32 should not call the runtime helper:\n{ir}"
        );
        assert!(
            !ir.contains("call i32 @saq_ptr_load_i32"),
            "ptr_load_i32 should not call the runtime helper:\n{ir}"
        );
        assert!(ir.contains("load i32, ptr"), "missing direct load:\n{ir}");
        assert!(ir.contains("store i32"), "missing direct store:\n{ir}");
    }

    #[test]
    fn indexed_pointer_builtins_use_gep() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                let block = unsafe { alloc(8) };
                if block == 0 { return 1; }
                unsafe { ptr_store_i32_at(block, 1, 42); };
                let value = unsafe { ptr_load_i32_at(block, 1) };
                unsafe { dealloc(block); };
                value
            }
        "#;
        let program = typed(source);
        let ir = emit_llvm_ir(&program, &options()).unwrap();
        assert!(
            ir.contains("getelementptr inbounds i32"),
            "indexed pointer access should use GEP:\n{ir}"
        );
        let (code, stdout) = run_with_options(source, &options());
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn small_private_leaf_functions_get_alwaysinline() {
        let source = r#"
            module demo;
            fn leaf(value: i32) -> i32 {
                value * 3 + 1
            }
            fn recursive(value: i32) -> i32 {
                if value <= 1 { 1 } else { value * recursive(value - 1) }
            }
            pub fn public_leaf(value: i32) -> i32 {
                value + 2
            }
            fn main() -> i32 {
                leaf(1) + recursive(3) + public_leaf(4)
            }
        "#;
        let program = typed(source);
        let ir = emit_llvm_ir(&program, &options()).unwrap();
        assert!(
            ir.contains("define i32 @saq_demo_leaf(i32 %arg0) alwaysinline"),
            "small private leaf should be alwaysinline:\n{ir}"
        );
        assert!(
            !ir.contains("define i32 @saq_demo_recursive(i32 %arg0) alwaysinline"),
            "recursive function must not be alwaysinline:\n{ir}"
        );
        assert!(
            !ir.contains("define i32 @saq_demo_public_leaf(i32 %arg0) alwaysinline"),
            "public function must not be alwaysinline:\n{ir}"
        );
    }

    #[test]
    fn arena_allocation_resets_and_reuses_blocks() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                let arena = arena_new();
                if arena == 0 { return 1; }
                let first = arena_alloc(arena, 8);
                let second = arena_alloc(arena, 8);
                if first == 0 || second == 0 { return 2; }
                unsafe { ptr_store_i32(first, 11); };
                unsafe { ptr_store_i32(second, 31); };
                let distinct = first != second;
                let values = unsafe { ptr_load_i32(first) == 11 && ptr_load_i32(second) == 31 };
                let used = arena_used_bytes(arena);
                arena_reset(arena);
                let third = arena_alloc(arena, 4);
                let reused = third != 0 && arena_used_bytes(arena) == 4;
                arena_free(arena);
                if distinct && values && used == 16 && reused { 42 } else { 3 }
            }
        "#;
        let (code, stdout) = run_with_options(source, &options());
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn try_converts_error_types_through_into_error() {
        let source = r#"
            module demo;
            enum Result<T, E> { Ok(T), Err(E) }
            struct ParseError { code: i32, empty: bool }
            struct AppError { code: i32, empty: bool }

            impl ParseError {
                pub fn into_error(self) -> AppError {
                    AppError { code: self.code, empty: self.empty }
                }
            }

            fn parse_number(value: i32) -> Result<i32, ParseError> {
                if value < 0 { return Result::Err(ParseError { code: 5, empty: false }); }
                if value == 0 { return Result::Err(ParseError { code: 0, empty: true }); }
                Result::Ok(value + 1)
            }

            fn run(value: i32) -> Result<i32, AppError> {
                let parsed = parse_number(value)?;
                Result::Ok(parsed * 2)
            }

            fn error_code(error: AppError) -> i32 {
                if error.empty { 7 } else { error.code }
            }

            fn main() -> i32 {
                let good = match run(20) { Result::Ok(value) => value, Result::Err(_) => -1 };
                let empty = match run(0) { Result::Ok(_) => -1, Result::Err(error) => error_code(error) };
                let bad = match run(-1) { Result::Ok(_) => -1, Result::Err(error) => error_code(error) };
                if good == 42 && empty == 7 && bad == 5 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn bare_timer_sleep_does_not_block_a_single_worker() {
        let source = r#"
            module demo;
            async fn sleeper(flag: u64) -> i32 {
                timer_sleep_ms(200);
                mutex_i32_set(flag, 1);
                0
            }
            async fn ticker(flag: u64) -> i32 {
                await yield_now();
                if mutex_i32_get(flag) == 0 { 1 } else { 0 }
            }
            async fn main() -> i32 {
                let flag = mutex_i32_new(0);
                let s = spawn(sleeper(flag));
                let t = spawn(ticker(flag));
                let early = await t;
                let _ = await s;
                if early == 1 && mutex_i32_get(flag) == 1 { 42 } else { 1 }
            }
        "#;
        let program = typed(source);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("timer-single-worker");
        compile_to_executable(&program, &options(), &output).unwrap();
        let result = Command::new(&output)
            .env("SAQ_WORKERS", "1")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(42), "{:?}", result.stderr);
        assert!(result.stderr.is_empty(), "{:?}", result.stderr);
    }

    #[test]
    fn async_timer_sleep_does_not_block_workers() {
        let source = r#"
            module demo;
            async fn sleeper(flag: u64) -> i32 {
                timer_sleep_ms(200).await;
                mutex_i32_set(flag, 1);
                0
            }
            async fn ticker(flag: u64) -> i32 {
                await yield_now();
                if mutex_i32_get(flag) == 0 { 1 } else { 0 }
            }
            async fn main() -> i32 {
                let flag = mutex_i32_new(0);
                let s1 = spawn(sleeper(flag));
                let s2 = spawn(sleeper(flag));
                let s3 = spawn(sleeper(flag));
                let s4 = spawn(sleeper(flag));
                let t = spawn(ticker(flag));
                let early = await t;
                let _ = await s1;
                let _ = await s2;
                let _ = await s3;
                let _ = await s4;
                if early == 1 && mutex_i32_get(flag) == 1 { 42 } else { 1 }
            }
        "#;
        let program = typed(source);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("timer-workers");
        compile_to_executable(&program, &options(), &output).unwrap();
        let result = Command::new(&output)
            .env("SAQ_WORKERS", "2")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(42), "{:?}", result.stderr);
        assert!(result.stderr.is_empty(), "{:?}", result.stderr);
    }

    #[test]
    fn async_catch_handles_panic_after_await() {
        let source = r#"
            module demo;
            async fn step(value: i32) -> i32 {
                await yield_now();
                if value == 0 { panic("async-boom"); }
                value
            }
            async fn main() -> i32 {
                let a = catch {
                    let x = step(2).await;
                    x + 1
                } with message { -1 };
                let b = catch {
                    let x = step(0).await;
                    x
                } with message {
                    println_str(message);
                    7
                };
                let c = catch {
                    step(0).await
                } with message {
                    await yield_now();
                    9
                };
                if a == 3 && b == 7 && c == 9 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42);
        assert!(stdout.contains("async-boom"), "{stdout}");
    }

    #[test]
    fn async_catch_supports_nested_bodies_and_handler_awaits() {
        let source = r#"
            module demo;
            async fn main() -> i32 {
                let value = catch {
                    let inner = catch {
                        await yield_now();
                        panic("inner-async");
                        1
                    } with inner_message {
                        await yield_now();
                        2
                    };
                    await yield_now();
                    panic("outer-async");
                    inner + 3
                } with outer_message {
                    4
                };
                if value == 4 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn catch_early_exits_pop_panic_frames() {
        let source = r#"
            module demo;
            enum Result<T, E> { Ok(T), Err(E) }

            fn early_return(mode: i32) -> i32 {
                let value = catch {
                    if mode == 0 { return 7; }
                    1
                } with message { 9 };
                value
            }

            fn break_outer_catch() -> i32 {
                let outer = catch {
                    var i = 0;
                    var steps = 0;
                    while i < 3 {
                        let _ = catch {
                            steps = steps + 1;
                            if steps == 2 { break; }
                            0
                        } with message { 0 };
                        i = i + 1;
                    }
                    panic("after-break");
                    1
                } with message { 42 };
                outer
            }

            fn continue_catch() -> i32 {
                var count = 0;
                var i = 0;
                while i < 4 {
                    i = i + 1;
                    let _ = catch {
                        if i == 2 { continue; }
                        count = count + 1;
                        0
                    } with message { 0 };
                    count = count + 10;
                }
                count
            }

            fn fail() -> Result<i32, i32> { Result::Err(5) }

            fn try_inside_catch() -> Result<i32, i32> {
                let value: i32 = catch {
                    let x = fail()?;
                    x
                } with message { 9 };
                Result::Ok(value)
            }

            fn main() -> i32 {
                let early = early_return(0);
                let broken = break_outer_catch();
                let continued = continue_catch();
                let first = try_inside_catch();
                let second = try_inside_catch();
                let first_err = match first { Result::Ok(_) => -1, Result::Err(error) => error };
                let second_err = match second { Result::Ok(_) => -1, Result::Err(error) => error };
                let recovered = catch { panic("after-try"); 1 } with message { 40 };
                if early == 7 && broken == 42 && continued == 33
                    && first_err == 5 && second_err == 5 && recovered == 40
                { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn async_catch_early_exits_pop_frames() {
        let source = r#"
            module demo;
            async fn early_return() -> i32 {
                let value = catch {
                    return 7;
                } with message { 9 };
                value
            }
            async fn break_outer_catch() -> i32 {
                let outer = catch {
                    var i = 0;
                    var steps = 0;
                    while i < 3 {
                        let _ = catch {
                            steps = steps + 1;
                            if steps == 2 { break; }
                            0
                        } with message { 0 };
                        i = i + 1;
                    }
                    panic("after-break");
                    1
                } with message { 42 };
                outer
            }
            async fn continue_catch() -> i32 {
                var count = 0;
                var i = 0;
                while i < 4 {
                    i = i + 1;
                    let _ = catch {
                        if i == 2 { continue; }
                        count = count + 1;
                        0
                    } with message { 0 };
                    count = count + 10;
                }
                count
            }
            async fn main() -> i32 {
                let early = early_return().await;
                let broken = break_outer_catch().await;
                let continued = continue_catch().await;
                let recovered = catch { panic("after-async"); 1 } with message { 40 };
                if early == 7 && broken == 42 && continued == 33 && recovered == 40 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn async_catch_try_early_exit_pops_frames() {
        let source = r#"
            module demo;
            enum Result<T, E> { Ok(T), Err(E) }
            async fn fail() -> Result<i32, i32> { Result::Err(5) }
            async fn try_catch() -> Result<i32, i32> {
                let value: i32 = catch {
                    let x = fail().await?;
                    x
                } with message { 9 };
                Result::Ok(value)
            }
            async fn main() -> i32 {
                let first = try_catch().await;
                let second = try_catch().await;
                let first_err = match first { Result::Ok(_) => -1, Result::Err(error) => error };
                let second_err = match second { Result::Ok(_) => -1, Result::Err(error) => error };
                let recovered = catch { panic("after-async-try"); 1 } with message { 40 };
                if first_err == 5 && second_err == 5 && recovered == 40 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn nested_enum_payloads_roundtrip() {
        let source = r#"
            module demo;
            enum Inner { A(i32), B }
            enum Outer { Wrap(Inner), Empty }
            fn inner_value(value: Inner) -> i32 {
                match value {
                    Inner::A(number) => number,
                    Inner::B => 0,
                }
            }
            fn main() -> i32 {
                let inner = Inner::A(42);
                let outer = Outer::Wrap(inner);
                match outer {
                    Outer::Wrap(value) => inner_value(value),
                    Outer::Empty => 1,
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_boxed_recursive_enums() {
        let source = r#"
            module demo;
            enum List { Cons(i32, Box<List>), Nil }
            enum Tree {
                Node { value: i32, left: Box<Tree>, right: Box<Tree> },
                Leaf,
            }
            fn build_list(n: i32) -> List {
                if n == 0 { return List::Nil; }
                List::Cons(n, box_new(build_list(n - 1)))
            }
            fn length(list: &List) -> i32 {
                match list {
                    List::Cons(_, tail) => {
                        let inner = box_get(&tail);
                        1 + length(&inner)
                    },
                    List::Nil => 0,
                }
            }
            fn sum_list(list: List) -> i32 {
                match list {
                    List::Cons(head, tail) => head + sum_list(box_take(tail)),
                    List::Nil => 0,
                }
            }
            fn leaf() -> Tree { Tree::Leaf }
            fn node(value: i32, left: Tree, right: Tree) -> Tree {
                Tree::Node { value: value, left: box_new(left), right: box_new(right) }
            }
            fn sum_tree(tree: Tree) -> i32 {
                match tree {
                    Tree::Node { value, left, right } => {
                        value + sum_tree(box_take(left)) + sum_tree(box_take(right))
                    },
                    Tree::Leaf => 0,
                }
            }
            fn main() -> i32 {
                let list = build_list(4);
                let len = length(&list);
                let list_sum = sum_list(list);
                let tree = node(1, node(2, leaf(), leaf()), node(3, leaf(), leaf()));
                let tree_sum = sum_tree(tree);
                let live = allocator_live_count();
                if len == 4 && list_sum == 10 && tree_sum == 6 && live == 0 {
                    42
                } else {
                    1
                }
            }
        "#;
        let mut options = options();
        options.allocator.mode = AllocatorMode::Tracking;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn drops_boxes_on_scope_exit_and_return() {
        let source = r#"
            module demo;
            struct Holder { boxed: Box<i32> }
            enum List { Cons(i32, Box<List>), Nil }
            fn build(n: i32) -> List {
                if n == 0 { return List::Nil; }
                List::Cons(n, box_new(build(n - 1)))
            }
            fn make_holder() {
                let holder = Holder { boxed: box_new(1) };
                let _ = box_get(&holder.boxed);
            }
            fn make_inner() {
                {
                    let boxed = box_new(2);
                    let _ = box_get(&boxed);
                }
            }
            fn make_box() -> Box<i32> {
                box_new(42)
            }
            fn main() -> i32 {
                make_holder();
                make_inner();
                let after_scope = allocator_live_count();

                {
                    let list = build(4);
                    let _ = list;
                }
                let after_list = allocator_live_count();

                let boxed = make_box();
                let value = box_get(&boxed);
                let before_take = allocator_live_count();
                let _ = box_take(boxed);
                let after_take = allocator_live_count();

                if after_scope == 0
                    && after_list == 0
                    && value == 42
                    && before_take == 1
                    && after_take == 0
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let mut options = options();
        options.allocator.mode = AllocatorMode::Tracking;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn sync_drop_flags_are_path_sensitive() {
        let source = r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                fn drop(&mut self) { println_i32(self.value); }
            }
            fn consume(resource: Resource) -> i32 {
                let _ = resource.value;
                0
            }
            fn moved_branch(flag: bool) {
                let boxed = box_new(1);
                if flag {
                    let _ = box_take(boxed);
                }
            }
            fn resource_branch(flag: bool) -> i32 {
                let resource = Resource { value: 7 };
                if flag { consume(resource) } else { 0 }
            }
            fn main() -> i32 {
                moved_branch(true);
                let moved = allocator_live_count();
                moved_branch(false);
                let kept = allocator_live_count();
                let a = resource_branch(true);
                let b = resource_branch(false);
                if moved == 0 as i64 && kept == 0 as i64 && a == 0 && b == 0 {
                    42
                } else {
                    1
                }
            }
        "#;
        let mut options = options();
        options.allocator.mode = AllocatorMode::Tracking;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
        assert_eq!(stdout, "7\n7\n");
    }

    #[test]
    fn break_and_continue_drop_inner_scopes() {
        let source = r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                fn drop(&mut self) { println_i32(self.value); }
            }
            fn break_cleanup() -> i64 {
                var i = 0;
                while i < 1 {
                    {
                        let boxed = box_new(2);
                        let _ = box_get(&boxed);
                        break;
                    }
                }
                allocator_live_count()
            }
            fn continue_cleanup() -> i64 {
                var i = 0;
                while i < 3 {
                    i = i + 1;
                    let boxed = box_new(i);
                    if i < 3 { continue; }
                    let _ = box_get(&boxed);
                }
                allocator_live_count()
            }
            fn resource_continue() {
                var i = 0;
                while i < 2 {
                    i = i + 1;
                    let resource = Resource { value: i };
                    if i == 1 { continue; }
                    let _ = resource.value;
                }
            }
            fn main() -> i32 {
                let broken = break_cleanup();
                let continued = continue_cleanup();
                resource_continue();
                if broken == 0 as i64 && continued == 0 as i64 {
                    42
                } else {
                    1
                }
            }
        "#;
        let mut options = options();
        options.allocator.mode = AllocatorMode::Tracking;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
        assert_eq!(stdout, "1\n2\n");
    }

    #[test]
    fn drops_boxes_when_async_tasks_complete() {
        let source = r#"
            module demo;
            async fn work() -> i32 {
                let boxed = box_new(7);
                await yield_now();
                box_get(&boxed)
            }
            async fn main() -> i32 {
                let task = spawn(work());
                let value = await task;
                let live = allocator_live_count();
                if value == 7 && live == 0 { 42 } else { 1 }
            }
        "#;
        let mut options = options();
        options.allocator.mode = AllocatorMode::Tracking;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn rejects_direct_recursive_enums_without_box() {
        let program = typed("module demo; enum Bad { Cons(Bad), Nil } fn main() -> i32 { 0 }");
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("bad");
        let error = compile_to_executable(&program, &options(), &output).unwrap_err();
        let message = format!("{error:?}");
        assert!(message.contains("direct recursive enum"), "{message}");
        assert!(message.contains("Box"), "{message}");
    }

    #[test]
    fn compiles_128_bit_integer_literals() {
        let source = r#"
            module demo;
            enum Big { V(u128), Empty }
            fn pick(big: Big) -> i32 {
                match big {
                    Big::V(340282366920938463463374607431768211455) => 1,
                    Big::V(_) => 2,
                    Big::Empty => 3,
                }
            }
            fn max_i() -> i128 { 170141183460469231731687303715884105727 }
            fn min_i() -> i128 { -170141183460469231731687303715884105728 }
            fn main() -> i32 {
                let max_u: u128 = 340282366920938463463374607431768211455;
                let hex_u: u128 = 0xFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF;
                let max_s: i128 = 170141183460469231731687303715884105727;
                let hex_s: i128 = 0x7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF;
                let min_s: i128 = -170141183460469231731687303715884105728;
                let u64_max: u64 = 18446744073709551615;
                let inferred = 170141183460469231731687303715884105727;
                let a = pick(Big::V(max_u));
                let b = pick(Big::V(0));
                let c = pick(Big::Empty);
                if max_u == hex_u
                    && max_s == hex_s
                    && min_s == min_i()
                    && max_s == max_i()
                    && inferred == max_s
                    && u64_max > 0 as u64
                    && a == 1 && b == 2 && c == 3
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_128_bit_enum_payloads() {
        let source = r#"
            module demo;
            enum Big { Value(i128), Small(i32), Empty }
            enum Boxed { Wrap(Big), None }
            enum StructBig { Value { inner: i128, tag: i32 }, Empty }
            struct Holder { tag: i32, big: Big }

            fn extract(big: Big) -> i128 {
                match big {
                    Big::Value(value) => value,
                    Big::Small(small) => small as i128,
                    Big::Empty => 0 as i128,
                }
            }
            fn nested(boxed: Boxed) -> i128 {
                match boxed {
                    Boxed::Wrap(inner) => extract(inner),
                    Boxed::None => -1 as i128,
                }
            }
            fn holder_value(holder: Holder) -> i128 {
                let tag = holder.tag;
                let value = extract(holder.big);
                if tag == 7 { value } else { -2 as i128 }
            }
            fn struct_value(value: StructBig) -> i128 {
                match value {
                    StructBig::Value { inner, .. } => inner,
                    StructBig::Empty => 0 as i128,
                }
            }
            fn main() -> i32 {
                let one: i128 = 1 as i128;
                let shift: i128 = 100 as i128;
                let huge: i128 = one << shift;
                let a = extract(Big::Value(huge));
                let b = extract(Big::Small(41));
                let c = extract(Big::Empty);
                let d = nested(Boxed::Wrap(Big::Value(huge)));
                let e = holder_value(Holder { tag: 7, big: Big::Value(huge) });
                let f = struct_value(StructBig::Value { inner: huge, tag: 1 });
                if a == huge
                    && b == 41 as i128
                    && c == 0 as i128
                    && d == huge
                    && e == huge
                    && f == huge
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_closures_with_captures() {
        let source = r#"
            module demo;
            struct Point { x: i32, y: i32 }
            fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
            fn main() -> i32 {
                let base = 10;
                let add_base = |x: i32| -> i32 { x + base };
                let twice = |x: i32| -> i32 { add_base(x) * 2 };
                let answer = || -> i32 { twice(16) };
                let clamped = |x: i32| -> i32 {
                    if x > 100 { return 100; }
                    x
                };
                let point = Point { x: 3, y: 7 };
                let sum_point = |p: Point| -> i32 { p.x + p.y };
                let nested = |x: i32| -> i32 {
                    let inner = |y: i32| -> i32 { y + base };
                    inner(x) + 1
                };
                let direct = apply(|x| x + 1, 41);
                let a = add_base(32);
                let b = twice(11);
                let c = answer();
                let d = clamped(200);
                let e = sum_point(point);
                let f = nested(31);
                if a == 42 && b == 42 && c == 52 && d == 100
                    && e == 10 && f == 42 && direct == 42
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn matches_or_patterns() {
        let source = r#"
            module demo;
            enum Number { Value(i32) }
            enum Inner { A(i32), B(i32) }
            enum Outer { Wrap(Inner), Empty }
            struct Point { x: i32, y: i32 }

            fn classify(number: Number) -> i32 {
                match number {
                    Number::Value(0) | Number::Value(1) => 10,
                    Number::Value(value) if value > 10 => 20,
                    Number::Value(_) => 30,
                }
            }
            fn pick(value: i32) -> i32 {
                match value {
                    0 | 1 | 2 => 1,
                    n if n > 10 => 2,
                    _ => 3,
                }
            }
            fn unwrap(outer: Outer) -> i32 {
                match outer {
                    Outer::Wrap(Inner::A(value) | Inner::B(value)) => value,
                    Outer::Empty => -1,
                }
            }
            fn point(point: Point) -> i32 {
                match point {
                    Point { x: 0 | 1, y } => y,
                    Point { x, y } => x + y,
                }
            }
            fn main() -> i32 {
                let a = classify(Number::Value(1));
                let b = classify(Number::Value(20));
                let c = classify(Number::Value(5));
                let d = pick(2);
                let e = pick(20);
                let f = pick(5);
                let g = unwrap(Outer::Wrap(Inner::A(42)));
                let h = unwrap(Outer::Wrap(Inner::B(7)));
                let i = unwrap(Outer::Empty);
                let j = point(Point { x: 1, y: 40 });
                let k = point(Point { x: 2, y: 40 });
                if a == 10 && b == 20 && c == 30 && d == 1 && e == 2 && f == 3
                    && g == 42 && h == 7 && i == -1 && j == 40 && k == 42
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn async_matches_or_patterns_with_bindings() {
        let source = r#"
            module demo;
            enum Number { Value(i32) }
            enum Inner { A(i32), B(i32) }
            enum Outer { Wrap(Inner), Empty }
            async fn classify(number: Number) -> i32 {
                match number {
                    Number::Value(0) | Number::Value(1) => {
                        await yield_now();
                        10
                    },
                    Number::Value(value) if value > 10 => 20,
                    Number::Value(_) => 30,
                }
            }
            async fn unwrap(outer: Outer) -> i32 {
                match outer {
                    Outer::Wrap(Inner::A(value) | Inner::B(value)) if value > 0 => {
                        await yield_now();
                        value
                    },
                    Outer::Wrap(_) => -2,
                    Outer::Empty => -1,
                }
            }
            async fn main() -> i32 {
                let a = classify(Number::Value(1)).await;
                let b = classify(Number::Value(20)).await;
                let c = classify(Number::Value(5)).await;
                let d = unwrap(Outer::Wrap(Inner::A(42))).await;
                let e = unwrap(Outer::Wrap(Inner::B(7))).await;
                let f = unwrap(Outer::Wrap(Inner::A(0))).await;
                let g = unwrap(Outer::Empty).await;
                if a == 10 && b == 20 && c == 30 && d == 42 && e == 7 && f == -2 && g == -1 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn matches_with_guards() {
        let source = r#"
            module demo;
            struct Point { x: i32, y: i32 }
            enum Inner { A(i32), B }
            enum Outer { Wrap(Inner), Pair(Point), Empty }
            enum Number { Value(i32) }

            fn classify(number: Number) -> i32 {
                match number {
                    Number::Value(value) if value > 10 => 1,
                    Number::Value(value) if value > 0 && value <= 10 => 2,
                    Number::Value(_) => 3,
                }
            }
            fn pick(value: i32) -> i32 {
                match value {
                    n if n > 10 => 10,
                    n if n > 0 => 20,
                    _ => 30,
                }
            }
            fn nested(outer: Outer) -> i32 {
                match outer {
                    Outer::Wrap(Inner::A(value)) if value > 10 => 1,
                    Outer::Wrap(Inner::A(value)) if value > 0 => 2,
                    Outer::Wrap(Inner::A(_)) => 3,
                    Outer::Wrap(Inner::B) => 4,
                    Outer::Pair(Point { x, y }) if x > y => 5,
                    Outer::Pair(_) => 6,
                    Outer::Empty => 7,
                }
            }
            fn main() -> i32 {
                let a = classify(Number::Value(20));
                let b = classify(Number::Value(5));
                let c = classify(Number::Value(0));
                let d = pick(20);
                let e = pick(5);
                let f = pick(0);
                let g = nested(Outer::Wrap(Inner::A(20)));
                let h = nested(Outer::Wrap(Inner::A(5)));
                let i = nested(Outer::Wrap(Inner::A(0)));
                let j = nested(Outer::Wrap(Inner::B));
                let k = nested(Outer::Pair(Point { x: 3, y: 1 }));
                let l = nested(Outer::Pair(Point { x: 1, y: 3 }));
                let m = nested(Outer::Empty);
                if a == 1 && b == 2 && c == 3
                    && d == 10 && e == 20 && f == 30
                    && g == 1 && h == 2 && i == 3 && j == 4 && k == 5 && l == 6 && m == 7
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn async_matches_with_guard_await() {
        let source = r#"
            module demo;
            enum Number { Value(i32) }
            async fn positive(value: i32) -> bool {
                await yield_now();
                value > 0
            }
            async fn classify(number: Number) -> i32 {
                match number {
                    Number::Value(value) if positive(value).await => 1,
                    Number::Value(_) => 2,
                }
            }
            async fn pick(value: i32) -> i32 {
                match value {
                    n if n > 10 => {
                        await yield_now();
                        10
                    },
                    n if n > 0 => 20,
                    _ => 30,
                }
            }
            async fn main() -> i32 {
                let a = classify(Number::Value(5)).await;
                let b = classify(Number::Value(0)).await;
                let c = pick(20).await;
                let d = pick(5).await;
                let e = pick(0).await;
                if a == 1 && b == 2 && c == 10 && d == 20 && e == 30 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn matches_nested_payload_patterns() {
        let source = r#"
            module demo;
            struct Point { x: i32, y: i32 }
            enum Inner { A(i32), B }
            enum Outer { Wrap(Inner), Pair(Point), Empty }
            enum Maybe { Some(Inner), None }

            fn check(outer: Outer) -> i32 {
                match outer {
                    Outer::Wrap(Inner::A(value)) => value + 100,
                    Outer::Wrap(Inner::B) => 200,
                    Outer::Pair(Point { x, y }) => x + y,
                    Outer::Empty => 0,
                }
            }
            fn literal(maybe: Maybe) -> i32 {
                match maybe {
                    Maybe::Some(Inner::A(0)) => 10,
                    Maybe::Some(Inner::A(_)) => 20,
                    Maybe::Some(Inner::B) => 30,
                    Maybe::None => 40,
                }
            }
            fn point_sum(point: Point) -> i32 {
                match point {
                    Point { x, y } => x + y,
                }
            }
            fn borrowed_sum(point: &Point) -> i32 {
                match point {
                    Point { x, .. } => x,
                }
            }
            fn main() -> i32 {
                let a = check(Outer::Wrap(Inner::A(1)));
                let b = check(Outer::Wrap(Inner::B));
                let c = check(Outer::Pair(Point { x: 3, y: 4 }));
                let d = check(Outer::Empty);
                let e = literal(Maybe::Some(Inner::A(0)));
                let f = literal(Maybe::Some(Inner::A(5)));
                let g = literal(Maybe::Some(Inner::B));
                let h = literal(Maybe::None);
                let i = point_sum(Point { x: 20, y: 22 });
                let point = Point { x: 42, y: 0 };
                let j = borrowed_sum(&point);
                if a == 101 && b == 200 && c == 7 && d == 0
                    && e == 10 && f == 20 && g == 30 && h == 40
                    && i == 42 && j == 42
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn async_matches_nested_payload_patterns() {
        let source = r#"
            module demo;
            struct Point { x: i32, y: i32 }
            enum Inner { A(i32), B }
            enum Outer { Wrap(Inner), Pair(Point), Empty }
            async fn check(outer: Outer) -> i32 {
                match outer {
                    Outer::Wrap(Inner::A(value)) => {
                        await yield_now();
                        value + 100
                    },
                    Outer::Wrap(Inner::B) => 200,
                    Outer::Pair(Point { x, y }) => {
                        await yield_now();
                        x + y
                    },
                    Outer::Empty => 0,
                }
            }
            async fn main() -> i32 {
                let a = check(Outer::Wrap(Inner::A(1))).await;
                let b = check(Outer::Wrap(Inner::B)).await;
                let c = check(Outer::Pair(Point { x: 3, y: 4 })).await;
                let d = check(Outer::Empty).await;
                if a == 101 && b == 200 && c == 7 && d == 0 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn match_selects_the_right_three_variant_arm() {
        let source = r#"
            module demo;
            enum Pick { A(i32), B(i32), C(i32) }
            fn pick(value: Pick) -> i32 {
                match value {
                    Pick::A(number) => number + 100,
                    Pick::B(number) => number + 200,
                    Pick::C(number) => number + 300,
                }
            }
            fn main() -> i32 {
                let a = pick(Pick::A(1));
                let b = pick(Pick::B(2));
                let c = pick(Pick::C(3));
                if a == 101 && b == 202 && c == 303 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn async_match_selects_the_right_three_variant_arm() {
        let source = r#"
            module demo;
            enum Pick { A(i32), B(i32), C(i32) }
            async fn pick(value: Pick) -> i32 {
                match value {
                    Pick::A(number) => {
                        await yield_now();
                        number + 100
                    },
                    Pick::B(number) => number + 200,
                    Pick::C(number) => {
                        await yield_now();
                        number + 300
                    },
                }
            }
            async fn main() -> i32 {
                let a = pick(Pick::A(1)).await;
                let b = pick(Pick::B(2)).await;
                let c = pick(Pick::C(3)).await;
                if a == 101 && b == 202 && c == 303 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_struct_variant_enums() {
        let source = r#"
            module demo;
            enum Shape {
                Circle { radius: i32 },
                Rect { width: i32, height: i32 },
                Empty,
            }
            enum Wrapper<T> {
                Value { inner: T, tag: i32 },
                Empty,
            }
            fn area(shape: Shape) -> i32 {
                match shape {
                    Shape::Circle { radius } => radius * radius * 3,
                    Shape::Rect { width, height } => width * height,
                    Shape::Empty => 0,
                }
            }
            fn unwrap(wrapper: Wrapper<i32>) -> i32 {
                match wrapper {
                    Wrapper::Value { inner, .. } => inner,
                    Wrapper::Empty => -1,
                }
            }
            fn main() -> i32 {
                let circle = area(Shape::Circle { radius: 2 });
                let rect = area(Shape::Rect { width: 6, height: 7 });
                let empty = area(Shape::Empty);
                let value = unwrap(Wrapper::Value { inner: 40, tag: 2 });
                let none = unwrap(Wrapper::Empty);
                if circle == 12 && rect == 42 && empty == 0 && value == 40 && none == -1 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_async_generic_function_values() {
        let source = r#"
            module demo;
            async fn id<T>(value: T) -> T {
                await yield_now();
                value
            }
            async fn plain(value: i32) -> i32 {
                await yield_now();
                value * 2
            }
            fn main() -> i32 {
                let f: fn(i32) -> i32 = id;
                let g: fn(i64) -> i64 = id;
                let h = id::<u8>;
                let p: fn(i32) -> i32 = plain;
                let a = f(40);
                let b = g(42 as i64);
                let c = h(7 as u8);
                let d = p(21);
                if a == 40 && b == 42 as i64 && c == 7 as u8 && d == 42 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_tuple_struct_invariants() {
        let source = r#"
            module demo;
            struct Range(i32, i32)
                invariant { self.0 <= self.1 };
            fn make(start: i32, end: i32) -> Range {
                Range(start, end)
            }
            fn main() -> i32 {
                let ok = make(1, 2);
                let bad_construct = catch {
                    let bad = Range(3, 2);
                    bad.0
                } with message { 7 };
                var range = Range(1, 2);
                let bad_assign = catch {
                    range = Range(5, 4);
                    0
                } with message { 8 };
                let bad_field = catch {
                    range.0 = 10;
                    0
                } with message { 9 };
                let read = range.0 + range.1;
                ok.1 + bad_construct + bad_assign + bad_field + read
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 38, "stdout={stdout}");
    }

    #[test]
    fn compiles_generic_tuple_struct_invariants() {
        let source = r#"
            module demo;
            struct Tagged<T>(T, i32)
                invariant { self.1 >= 0 };
            fn main() -> i32 {
                let a = Tagged(1, 2);
                let b = Tagged(3 as i64, 4);
                let bad_construct = catch {
                    let bad = Tagged(5, -1);
                    bad.1
                } with message { 7 };
                var c = Tagged(6, 8);
                let bad_assign = catch {
                    c = Tagged(7, -2);
                    0
                } with message { 9 };
                let bad_field = catch {
                    c.1 = -3;
                    0
                } with message { 11 };
                a.1 + b.1 + bad_construct + bad_assign + bad_field
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 33, "stdout={stdout}");
    }

    #[test]
    fn compiles_trait_impl_specialization() {
        let source = r#"
            module demo;
            trait Show { fn show(&self) -> i32; }
            struct Wrapper<T> { value: T }
            struct Inner<T> { value: T }
            impl<T> Show for Wrapper<T> {
                fn show(&self) -> i32 { 1 }
            }
            impl<T> Show for Wrapper<Inner<T>> {
                fn show(&self) -> i32 { 2 }
            }
            impl Show for Wrapper<i32> {
                fn show(&self) -> i32 { 42 }
            }
            fn describe<T: Show>(value: T) -> i32 { value.show() }
            fn show_generic<T>(value: Wrapper<T>) -> i32 { value.show() }
            fn main() -> i32 {
                let generic = Wrapper { value: true };
                let nested = Wrapper { value: Inner { value: true } };
                let specific = Wrapper { value: 7 };
                let a = generic.show();
                let b = nested.show();
                let c = specific.show();
                let g = describe(generic);
                let h = describe(nested);
                let i = describe(specific);
                let j = show_generic(generic);
                let k = show_generic(nested);
                let l = show_generic(specific);
                let dyn_generic: &dyn Show = &generic;
                let dyn_nested: &dyn Show = &nested;
                let dyn_specific: &dyn Show = &specific;
                let d = dyn_generic.show();
                let e = dyn_nested.show();
                let f = dyn_specific.show();
                if a == 1
                    && b == 2
                    && c == 42
                    && g == 1
                    && h == 2
                    && i == 42
                    && j == 1
                    && k == 2
                    && l == 42
                    && d == 1
                    && e == 2
                    && f == 42
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_generic_struct_invariants() {
        let source = r#"
            module demo;
            struct Tagged<T> {
                tag: T,
                value: i32,
                invariant { self.value >= 0 }
            }
            fn main() -> i32 {
                let a = Tagged { tag: 1, value: 2 };
                let b = Tagged { tag: 3 as i64, value: 4 };
                let bad_construct = catch {
                    let bad = Tagged { tag: 5, value: -1 };
                    bad.value
                } with message { 7 };
                var c = Tagged { tag: 6, value: 8 };
                let bad_assign = catch {
                    c = Tagged { tag: 7, value: -2 };
                    0
                } with message { 9 };
                let bad_field = catch {
                    c.value = -3;
                    0
                } with message { 11 };
                a.value + b.value + bad_construct + bad_assign + bad_field
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 33, "stdout={stdout}");
    }

    #[test]
    fn compiles_async_contracts() {
        let source = r#"
            module demo;
            async fn divide(a: i32, b: i32) -> i32
                requires b != 0
                ensures result * b == a
            {
                await yield_now();
                await yield_now();
                a / b
            }
            async fn wrong(a: i32) -> i32
                ensures result > a
            {
                await yield_now();
                a
            }
            async fn early(value: i32) -> i32
                ensures result > 100
            {
                await yield_now();
                return value;
            }
            async fn recover() -> i32 {
                let ok = divide(42, 1).await;
                let bad_requires = catch { divide(1, 0).await } with message { 7 };
                let bad_ensures = catch { wrong(3).await } with message { 8 };
                let bad_return = catch { early(1).await } with message { 9 };
                if ok == 42 && bad_requires == 7 && bad_ensures == 8 && bad_return == 9 {
                    42
                } else {
                    1
                }
            }
            fn main() -> i32 { recover() }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_async_contracts_with_droppable_results() {
        let source = r#"
            module demo;
            struct Holder { value: i32 }
            impl Drop for Holder {
                fn drop(&mut self) { println_i32(self.value); }
            }
            async fn make(value: i32) -> Holder
                ensures result.value == value
            {
                await yield_now();
                await yield_now();
                Holder { value: value }
            }
            async fn run() -> i32 {
                let holder = make(42).await;
                holder.value
            }
            fn main() -> i32 { run() }
        "#;
        let mut options = options();
        options.allocator.mode = AllocatorMode::Tracking;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
        assert_eq!(stdout, "42\n");
    }

    #[test]
    fn compiles_struct_invariants() {
        let source = r#"
            module demo;
            struct Range {
                start: i32,
                end: i32,
                invariant { self.start <= self.end }
            }
            fn make(start: i32, end: i32) -> Range {
                Range { start: start, end: end }
            }
            fn main() -> i32 {
                let ok = make(1, 2);
                let bad_construct = catch {
                    let bad = Range { start: 3, end: 2 };
                    bad.start
                } with message { 7 };
                var range = Range { start: 1, end: 2 };
                let bad_assign = catch {
                    range = Range { start: 5, end: 4 };
                    0
                } with message { 8 };
                let bad_field = catch {
                    range.end = 0;
                    0
                } with message { 9 };
                let good_field = catch {
                    range.end = 3;
                    0
                } with message { 10 };
                ok.end + bad_construct + bad_assign + bad_field + good_field
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 26, "stdout={stdout}");
    }

    #[test]
    fn compiles_higher_ranked_lifetimes() {
        let source = r#"
            module demo;
            trait Marker { fn mark(&self) -> i32; }
            struct Value { v: i32 }
            impl Marker for Value { fn mark(&self) -> i32 { self.v } }
            struct Holder { f: for<'a> fn(&'a i32) -> &'a i32 }
            fn identity<'a>(value: &'a i32) -> &'a i32 { value }
            fn apply(f: for<'a> fn(&'a i32) -> &'a i32, value: &i32) -> i32 {
                *f(value)
            }
            fn use_where<T>(value: T) -> T where for<'a> T: Marker { value }
            fn make() -> for<'a> fn(&'a i32) -> &'a i32 { identity }
            fn main() -> i32 {
                let f: for<'a> fn(&'a i32) -> &'a i32 = identity;
                let holder = Holder { f: identity };
                let g = make();
                let x = 42;
                let wrapped = use_where(Value { v: 1 });
                apply(identity, &x) + *f(&x) + *(holder.f)(&x) + *g(&x) + wrapped.v - 127
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_runtime_contracts() {
        let source = r#"
            module demo;
            fn divide(a: i32, b: i32) -> i32
                requires b != 0
                ensures result * b == a
            {
                a / b
            }
            fn wrong(a: i32) -> i32
                ensures result > a
            {
                a
            }
            fn early(value: i32) -> i32
                ensures result >= 0
            {
                if value < 0 { return 0; }
                value
            }
            fn unit(flag: bool) requires flag {}
            fn main() -> i32 {
                let ok = divide(42, 1);
                let requires_failed = catch { divide(1, 0) } with message { 7 };
                let ensures_failed = catch { wrong(3) } with message { 8 };
                let unit_failed = catch { unit(false); 0 } with message { 9 };
                let early_ok = early(-5);
                if ok == 42
                    && requires_failed == 7
                    && ensures_failed == 8
                    && unit_failed == 9
                    && early_ok == 0
                {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_unsafe_blocks_and_functions() {
        let source = r#"
            module demo;
            unsafe fn danger(value: i32) -> i32 { value }
            unsafe fn outer(value: i32) -> i32 { danger(value) }
            unsafe fn read(ptr: *const i32) -> i32 { *ptr }
            async fn async_unsafe(value: i32) -> i32 {
                await yield_now();
                unsafe { danger(value) }
            }
            fn main() -> i32 {
                let a = unsafe { danger(40) };
                let b = unsafe { outer(2) };
                let c = unsafe { async_unsafe(0) };
                if a == 40 && b == 2 && c == 0 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_use_site_lifetime_arguments() {
        let source = r#"
            module demo;
            struct Pair<'a> { left: &'a i32, right: &'a i32 }
            fn get<'a>(pair: Pair<'a>) -> &'a i32 { pair.left }
            fn get_static(pair: Pair<'static>) -> i32 { *pair.right }
            fn main() -> i32 {
                let x = 40;
                let y = 2;
                let pair: Pair = Pair { left: &x, right: &y };
                let static_pair: Pair<'static> = Pair { left: &x, right: &y };
                *get(pair) + get_static(static_pair)
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_explicit_lifetimes() {
        let source = r#"
            module demo;
            struct Pair<'a> { left: &'a i32, right: &'a i32 }
            fn first<'a>(a: &'a i32, b: &'a i32) -> &'a i32 { b }
            fn reborrow<'a>(a: &'a i32) -> &'a i32 { &*a }
            fn rebind<'a: 'b, 'b>(a: &'a i32) -> &'b i32 { a }
            fn keep<'a, T: 'a>(value: &'a T) -> &'a T { value }
            fn sum(pair: &Pair) -> i32 { *pair.left + *pair.right }
            fn main() -> i32 {
                let x = 40;
                let y = 2;
                let pair = Pair { left: &x, right: &y };
                let a = *first(&x, &y);
                let b = *reborrow(&x);
                let c = *rebind(&x);
                let d = *keep(&x);
                if a == 2 && b == 40 && c == 40 && d == 40 && sum(&pair) == 42 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_generic_function_values() {
        let source = r#"
            module demo;
            fn id<T>(value: T) -> T { value }
            fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
            struct Mapper { f: fn(i32) -> i32 }
            fn make() -> fn(i32) -> i32 { id }
            fn main() -> i32 {
                let f: fn(i32) -> i32 = id;
                let g: fn(i64) -> i64 = id;
                let t = id::<u8>;
                let a = f(41);
                let b = g(42 as i64);
                let u = t(7 as u8);
                let c = apply(id, 42);
                let mapper = Mapper { f: id };
                let d = (mapper.f)(42);
                let h = make();
                let e = h(42);
                if a == 41 && b == 42 as i64 && u == 7 as u8
                    && c == 42 && d == 42 && e == 42 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_function_pointers_and_indirect_calls() {
        let source = r#"
            module demo;
            fn double(value: i32) -> i32 { value * 2 }
            fn add_one(value: i32) -> i32 { value + 1 }
            struct Mapper { f: fn(i32) -> i32 }
            fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
            fn main() -> i32 {
                let mapper = Mapper { f: double };
                let a = (mapper.f)(21);
                let b = apply(add_one, 41);
                if a == 42 && b == 42 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn catch_handles_panics_and_resumes_after_the_expression() {
        let source = r#"
            module demo;
            fn risky(mode: i32) -> i32 {
                if mode == 1 { panic("caught-boom"); }
                10
            }
            fn main() -> i32 {
                let normal = catch { risky(0) } with message { 20 };
                let caught = catch { risky(1) } with message {
                    println_str(message);
                    30
                };
                let asserted = catch { assert(false); 1 } with message { 5 };
                let nested = catch {
                    let inner = catch { panic("inner"); 1 } with inner_message { 2 };
                    panic("outer");
                    inner + 3
                } with outer_message { 4 };
                if normal == 10 && caught == 30 && asserted == 5 && nested == 4 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42);
        assert!(stdout.contains("caught-boom"), "{stdout}");
    }

    #[test]
    fn resumable_catch_continues_after_the_panicking_statement() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                var total = 0;
                let _ = catch {
                    total = total + 1;
                    panic("resume-boom");
                    total = total + 2;
                } with message {
                    total = total + 10;
                    resume();
                };

                var branch = 0;
                let _ = catch {
                    branch = branch + 1;
                    if branch == 1 {
                        panic("branch-boom");
                    }
                    branch = branch + 5;
                } with message {
                    branch = branch + 10;
                    resume();
                };

                if total == 13 && branch == 16 {
                    42
                } else {
                    1
                }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn resumable_async_catch_continues_across_awaits() {
        let source = r#"
            module demo;
            async fn recover() -> i32 {
                var total = 0;
                let _ = catch {
                    total = total + 1;
                    await yield_now();
                    if total == 1 {
                        panic("async-resume-boom");
                    }
                    total = total + 2;
                    await yield_now();
                    total = total + 4;
                } with message {
                    await yield_now();
                    total = total + 10;
                    resume();
                };
                total
            }
            fn fail() {
                panic("async-tail-boom");
            }
            async fn tail_recover() -> i32 {
                var total = 0;
                let _ = catch {
                    total = total + 1;
                    await yield_now();
                    fail()
                } with message {
                    total = total + 10;
                    resume();
                };
                total + 2
            }
            async fn main() -> i32 {
                let value = recover().await;
                let tail = tail_recover().await;
                if value == 17 && tail == 13 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn catch_is_not_intercepted_in_abort_mode() {
        let mut options = options();
        options.panic_abort = true;
        let (status, stderr) = run_with_stderr(
            "module demo; fn main() -> i32 { let value = catch { panic(\"abort-catch\"); 1 } with message { 2 }; value }",
            &options,
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(6));
        }
        assert!(stderr.contains("abort-catch"), "{stderr}");
    }

    #[test]
    fn catch_survives_release_optimization() {
        let source = r#"
            module demo;
            fn risky() -> i32 { panic("release-boom") }
            fn main() -> i32 {
                let value = catch { risky() } with message { 42 };
                value
            }
        "#;
        let mut options = options();
        options.opt_level = OptLevel::O2;
        let (code, stdout) = run_with_options(source, &options);
        assert_eq!(code, 42, "stdout={stdout}");
    }

    #[test]
    fn compiles_generic_structs_and_method_receivers() {
        let (code, _) = run(r#"
            module demo;
            struct Pair<T> { first: T, second: T }
            impl<T> Pair<T> {
                fn first(&self) -> T { self.first }
            }
            fn main() -> i32 {
                let pair: Pair<i32> = Pair { first: 40, second: 2 };
                pair.first() + pair.second
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_generic_enums() {
        let (code, _) = run(r#"
            module demo;
            enum Maybe<T> { None, Some(T) }
            fn main() -> i32 {
                let value: Maybe<i32> = Maybe::Some(42);
                match value {
                    Maybe::Some(inner) => inner,
                    Maybe::None => 0,
                }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_generic_methods() {
        let (code, _) = run(r#"
            module demo;
            struct Holder { value: i32 }
            impl Holder {
                fn echo<T>(&self, value: T) -> T { value }
            }
            fn main() -> i32 {
                let holder = Holder { value: 0 };
                holder.echo(42)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_struct_enum_payloads() {
        let (code, _) = run(r#"
            module demo;
            struct Point { x: i32, y: i32 }
            enum Shape { Empty, Point(Point), Labeled(Point, i32) }
            fn main() -> i32 {
                let shape = Shape::Point(Point { x: 40, y: 2 });
                match shape {
                    Shape::Point(point) => point.x + point.y,
                    Shape::Labeled(point, extra) => point.x + extra,
                    Shape::Empty => 0,
                }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_nested_generic_enum_payloads() {
        let (code, _) = run(r#"
            module demo;
            struct Pair<T> { first: T, second: T }
            enum Wrapper { Empty, Some(Pair<i32>) }
            fn main() -> i32 {
                let value: Wrapper = Wrapper::Some(Pair<i32> { first: 40, second: 2 });
                match value {
                    Wrapper::Some(pair) => pair.first + pair.second,
                    Wrapper::Empty => 0,
                }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_generic_enum_with_struct_payload() {
        let (code, _) = run(r#"
            module demo;
            struct Point { x: i32, y: i32 }
            enum Maybe<T> { None, Some(T) }
            fn main() -> i32 {
                let value: Maybe<Point> = Maybe::Some(Point { x: 40, y: 2 });
                match value {
                    Maybe::Some(point) => point.x + point.y,
                    Maybe::None => 0,
                }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_nll_borrow_reuse() {
        let (code, _) = run(r#"
            module demo;
            fn main() -> i32 {
                var x = 1;
                let r = &mut x;
                *r = 2;
                x = 3;
                x
            }
            "#);
        assert_eq!(code, 3);
    }

    #[test]
    fn compiles_dynamic_trait_dispatch() {
        let (code, _) = run(r#"
            module demo;
            trait Describe { fn value(&self) -> i32; }
            struct User { id: i32 }
            impl Describe for User {
                fn value(&self) -> i32 { self.id }
            }
            fn read(value: &dyn Describe) -> i32 { value.value() }
            fn main() -> i32 {
                let user = User { id: 42 };
                read(&user)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_multiple_generic_impl_instantiations_as_dyn() {
        let (code, _) = run(r#"
            module demo;
            trait Show {
                type Item;
                fn get(&self) -> Self::Item;
            }
            struct Wrapper<T> { value: T }
            impl<T> Show for Wrapper<T> {
                type Item = T;
                fn get(&self) -> Self::Item { self.value }
            }
            fn read_i(value: &dyn Show<Item = i32>) -> i32 { value.get() }
            fn read_bool(value: &dyn Show<Item = bool>) -> bool { value.get() }
            fn main() -> i32 {
                let number = Wrapper { value: 40 };
                let flag = Wrapper { value: true };
                let extra = match read_bool(&flag) {
                    true => 2,
                    false => 0,
                };
                read_i(&number) + extra
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_gat_trait_object_supertrait_upcast() {
        let (code, _) = run(r#"
            module demo;
            trait Base {
                type Out<T>;
                fn base(&self) -> Self::Out<i32>;
            }
            trait Derived: Base {
                fn derived(&self) -> i32;
            }
            struct Value { a: i32 }
            impl Base for Value {
                type Out<T> = T;
                fn base(&self) -> Self::Out<i32> { self.a }
            }
            impl Derived for Value {
                fn derived(&self) -> i32 { 2 }
            }
            fn read(value: &dyn Derived<Out<i32> = i32>) -> i32 {
                let base: &dyn Base<Out<i32> = i32> = value;
                base.base() + value.derived()
            }
            fn main() -> i32 {
                let value = Value { a: 40 };
                read(&value)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_bounded_gat_trait_object() {
        let (code, _) = run(r#"
            module demo;
            trait Factory {
                type Output<T>;
                fn get(&self) -> Self::Output<i32>;
            }
            struct IntFactory {}
            impl Factory for IntFactory {
                type Output<T> = T;
                fn get(&self) -> Self::Output<i32> { 42 }
            }
            fn read(value: &dyn Factory<Output<i32> = i32>) -> i32 {
                value.get()
            }
            fn main() -> i32 {
                let factory = IntFactory {};
                read(&factory)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_generic_impl_as_dyn_target() {
        let (code, _) = run(r#"
            module demo;
            trait Show {
                type Item;
                fn get(&self) -> Self::Item;
            }
            struct Wrapper<T> { value: T }
            impl<T> Show for Wrapper<T> {
                type Item = T;
                fn get(&self) -> Self::Item { self.value }
            }
            fn show_it(value: &dyn Show<Item = i32>) -> i32 {
                value.get()
            }
            fn main() -> i32 {
                let wrapped = Wrapper { value: 42 };
                show_it(&wrapped)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_dyn_associated_type_binding() {
        let (code, _) = run(r#"
            module demo;
            trait Container {
                type Item;
                fn get(&self) -> Self::Item;
            }
            struct IntBox { value: i32 }
            impl Container for IntBox {
                type Item = i32;
                fn get(&self) -> Self::Item { self.value }
            }
            fn read(value: &dyn Container<Item = i32>) -> i32 {
                value.get()
            }
            fn main() -> i32 {
                let boxed = IntBox { value: 42 };
                read(&boxed)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_dyn_associated_type_binding_arguments() {
        let (code, _) = run(r#"
            module demo;
            trait Mapper {
                type Item;
                fn echo(&self, value: Self::Item) -> Self::Item;
            }
            struct IntMapper { value: i32 }
            impl Mapper for IntMapper {
                type Item = i32;
                fn echo(&self, value: Self::Item) -> Self::Item { value }
            }
            fn use_it(value: &dyn Mapper<Item = i32>) -> i32 {
                value.echo(7)
            }
            fn main() -> i32 {
                let mapper = IntMapper { value: 0 };
                use_it(&mapper)
            }
            "#);
        assert_eq!(code, 7);
    }

    #[test]
    fn compiles_generic_associated_type_projection() {
        let (code, _) = run(r#"
            module demo;
            trait Factory {
                type Output<T>;
                fn id(&self) -> i32;
            }
            struct IntFactory {}
            impl Factory for IntFactory {
                type Output<T> = T;
                fn id(&self) -> i32 { 1 }
            }
            fn make() -> IntFactory::Output<i32> { 42 }
            fn main() -> i32 { make() }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_supertrait_dyn_associated_upcast() {
        let (code, _) = run(r#"
            module demo;
            trait Base {
                type Out;
                fn base(&self) -> Self::Out;
            }
            trait Derived: Base {
                fn derived(&self) -> i32;
                fn derived_base(&self) -> Self::Out;
            }
            struct Value { a: i32 }
            impl Base for Value {
                type Out = i32;
                fn base(&self) -> Self::Out { self.a }
            }
            impl Derived for Value {
                fn derived(&self) -> i32 { 2 }
                fn derived_base(&self) -> Self::Out { self.a + 1 }
            }
            fn read(value: &dyn Derived<Out = i32>) -> i32 {
                let base: &dyn Base<Out = i32> = value;
                let _ = value.derived_base();
                base.base() + value.derived()
            }
            fn main() -> i32 {
                let value = Value { a: 40 };
                read(&value)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_supertrait_upcast() {
        let (code, _) = run(r#"
            module demo;
            trait Base { fn base(&self) -> i32; }
            trait Derived: Base { fn derived(&self) -> i32; }
            struct Value { a: i32, b: i32 }
            impl Base for Value { fn base(&self) -> i32 { self.a } }
            impl Derived for Value { fn derived(&self) -> i32 { self.b } }
            fn read(value: &dyn Derived) -> i32 {
                let base: &dyn Base = value;
                base.base() + value.derived()
            }
            fn main() -> i32 {
                let value = Value { a: 40, b: 2 };
                read(&value)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn emits_windows_stable_target_triples() {
        let source = r#"
            module demo;
            #[ffi(C)]
            pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
            fn main() -> i32 { add(40, 2) }
        "#;
        let program = typed(source);
        for triple in ["x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"] {
            let mut codegen = options();
            codegen.target = triple.to_string();
            let ir = crate::emit_llvm_ir(&program, &codegen).expect("emit windows ir");
            assert!(
                ir.contains(&format!("target triple = \"{triple}\"")),
                "{ir}"
            );
            assert!(ir.contains("define i32 @add(i32 %arg0, i32 %arg1)"));
        }
    }

    #[test]
    fn windows_objects_emit_seh_unwind_tables_and_link_pe() {
        let source = r#"
            module demo;
            fn main() -> i32 { 42 }
        "#;
        let program = typed(source);
        let mut codegen = options();
        codegen.target = "x86_64-pc-windows-msvc".to_string();
        codegen.effect_runtime = false;
        codegen.task_runtime = false;
        codegen.debug_info = false;
        codegen.emit_debug_symbols = false;
        let ir = crate::emit_llvm_ir(&program, &codegen).expect("emit windows ir");
        assert!(ir.contains("attributes #0 = { uwtable }"));
        assert!(ir.contains("define i32 @main() #0 {"));

        let dir = tempfile::tempdir().unwrap();
        let ll = dir.path().join("windows.ll");
        std::fs::write(&ll, &ir).unwrap();
        let object = dir.path().join("windows.obj");
        let compiled = Command::new(clang_binary())
            .arg("--target=x86_64-pc-windows-msvc")
            .arg("-c")
            .arg(&ll)
            .arg("-o")
            .arg(&object)
            .output()
            .expect("run clang");
        assert!(
            compiled.status.success(),
            "clang failed: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let sections = coff_sections(&object);
        assert!(
            sections.iter().any(|section| section == ".pdata"),
            "{sections:?}"
        );
        assert!(
            sections.iter().any(|section| section == ".xdata"),
            "{sections:?}"
        );

        let Some(lld_link) = find_lld_link() else {
            eprintln!("skipping PE link: lld-link is not installed");
            return;
        };
        let stub = dir.path().join("stub.c");
        std::fs::write(
            &stub,
            r#"
            void saq_allocator_configure(int mode, long long fail) {
                (void)mode; (void)fail;
            }
            int saq_executor_shutdown(void) { return 0; }
            int saq_panicked(void) { return 0; }
            int saq_panic_guard(int (*entry)(void)) { return entry(); }
            "#,
        )
        .unwrap();
        let stub_object = dir.path().join("stub.obj");
        let compiled = Command::new(clang_binary())
            .arg("--target=x86_64-pc-windows-msvc")
            .arg("-c")
            .arg(&stub)
            .arg("-o")
            .arg(&stub_object)
            .output()
            .expect("compile windows stub");
        assert!(
            compiled.status.success(),
            "stub clang failed: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let executable = dir.path().join("windows.exe");
        let linked = Command::new(lld_link)
            .arg("/entry:main")
            .arg("/subsystem:console")
            .arg("/nodefaultlib")
            .arg(format!("/out:{}", executable.display()))
            .arg(&object)
            .arg(&stub_object)
            .output()
            .expect("run lld-link");
        assert!(
            linked.status.success(),
            "lld-link failed: {}",
            String::from_utf8_lossy(&linked.stderr)
        );
        let (machine, subsystem) = pe_header(&executable);
        assert_eq!(machine, 0x8664);
        assert_eq!(subsystem, 3);
    }

    #[test]
    fn windows_panic_frames_emit_seh_unwind_tables() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                let value = catch { panic("windows-boom"); 1 } with message { 42 };
                value
            }
        "#;
        let program = typed(source);
        let mut codegen = options();
        codegen.target = "x86_64-pc-windows-msvc".to_string();
        codegen.effect_runtime = false;
        codegen.task_runtime = false;
        codegen.debug_info = false;
        codegen.emit_debug_symbols = false;
        let ir = crate::emit_llvm_ir(&program, &codegen).expect("emit windows panic ir");
        assert!(ir.contains("call i32 @setjmp"));
        assert!(ir.contains("attributes #0 = { uwtable }"));

        let dir = tempfile::tempdir().unwrap();
        let ll = dir.path().join("panic.ll");
        std::fs::write(&ll, &ir).unwrap();
        let object = dir.path().join("panic.obj");
        let compiled = Command::new(clang_binary())
            .arg("--target=x86_64-pc-windows-msvc")
            .arg("-c")
            .arg(&ll)
            .arg("-o")
            .arg(&object)
            .output()
            .expect("run clang");
        assert!(
            compiled.status.success(),
            "clang failed: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let sections = coff_sections(&object);
        assert!(
            sections.iter().any(|section| section == ".pdata"),
            "{sections:?}"
        );
        assert!(
            sections.iter().any(|section| section == ".xdata"),
            "{sections:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn builds_and_loads_a_saqima_plugin() {
        let source = r#"
            module demo.plugin;
            #[plugin(
                name = "demo.plugin",
                version = "1.2.3",
                capabilities = "network",
                shutdown = "plugin_shutdown"
            )]
            #[ffi(C)]
            pub extern "C" fn plugin_init() -> i32 { 0 }
            #[ffi(C)]
            pub extern "C" fn plugin_shutdown() { }
            #[ffi(C)]
            pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
            fn main() -> i32 { 0 }
        "#;
        let program = typed(source);
        let mut codegen = options();
        codegen.target = "host".to_string();
        let ir = crate::emit_llvm_ir(&program, &codegen).expect("emit plugin ir");
        assert!(ir.contains("@saq_plugin_descriptor = global"));
        assert!(ir.contains("@saq_plugin_exports = private unnamed_addr constant"));

        let dir = tempfile::tempdir().unwrap();
        let ll = dir.path().join("plugin.ll");
        std::fs::write(&ll, &ir).unwrap();
        let extension = if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        };
        let library = dir.path().join(format!("libdemo_plugin.{extension}"));
        let compiled = Command::new("clang")
            .arg("-shared")
            .arg("-fPIC")
            .arg("-Wno-override-module")
            .arg(&ll)
            .arg("-o")
            .arg(&library)
            .output()
            .expect("run clang");
        assert!(
            compiled.status.success(),
            "clang failed: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );

        let host =
            saqima_runtime::plugin::PluginHost::new("saqima-test").with_capability("network");
        let mut plugin = saqima_runtime::plugin::load_plugin(&library, &host).expect("load plugin");
        assert_eq!(plugin.descriptor().name, "demo.plugin");
        assert_eq!(plugin.descriptor().version, "1.2.3");
        assert_eq!(plugin.descriptor().capabilities, ["network"]);
        assert_eq!(plugin.export_names().collect::<Vec<_>>(), ["add"]);
        let add: unsafe extern "C" fn(i32, i32) -> i32 =
            unsafe { std::mem::transmute(plugin.export("add").expect("add export")) };
        assert_eq!(unsafe { add(40, 2) }, 42);
        plugin.shutdown();
    }

    #[test]
    fn exports_c_abi_functions() {
        let source = r#"
            module demo;
            #[ffi(C)]
            pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
            #[ffi(C)]
            #[ownership(ptr = borrow_shared)]
            #[safety("ptr must point to a valid, readable i32")]
            pub extern "C" fn peek(ptr: *const i32) -> i32 { unsafe { *ptr } }
            #[ffi(C)]
            pub extern "C" fn notify(value: i32) { println_i32(value); }
        "#;
        let program = typed(source);
        let ir = crate::emit_llvm_ir(&program, &options()).expect("emit ir");
        assert!(ir.contains("define i32 @add(i32 %arg0, i32 %arg1)"));
        assert!(ir.contains("define i32 @peek(ptr %arg0)"));
        assert!(ir.contains("define void @notify(i32 %arg0)"));

        let dir = tempfile::tempdir().unwrap();
        let ir_object = dir.path().join("module.o");
        compile_ir_text_to_object(&ir, &options(), &ir_object).expect("compile module");
        let c_path = dir.path().join("main.c");
        std::fs::write(
            &c_path,
            r#"
            extern int add(int, int);
            extern int peek(const int *);
            extern void notify(int);

            int main(void) {
                int value = 40;
                notify(value + 2);
                if (add(value, 2) != 42) { return 1; }
                if (peek(&value) != 40) { return 2; }
                return 42;
            }
            "#,
        )
        .unwrap();
        let c_object = dir.path().join("main.o");
        let compiled = Command::new(clang_binary())
            .arg("-c")
            .arg(&c_path)
            .arg("-o")
            .arg(&c_object)
            .output()
            .expect("compile c caller");
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let output = dir.path().join("program");
        link_object_files(&[ir_object, c_object], &output, &options()).expect("link");
        let result = Command::new(&output).output().expect("run");
        assert_eq!(result.status.code(), Some(42));
        assert_eq!(String::from_utf8_lossy(&result.stdout), "42\n");
    }

    #[test]
    fn compiles_variadic_printf_ffi() {
        let source = r#"
            module demo;
            #[ffi(C)]
            unsafe extern "C" fn printf(format: String, ...) -> i32;
            fn main() -> i32 {
                let written = unsafe { printf("value=%d\n", 42) };
                if written == 9 { 42 } else { 1 }
            }
        "#;
        let (code, stdout) = run(source);
        assert_eq!(code, 42, "stdout={stdout}");
        assert_eq!(stdout, "value=42\n");
    }

    #[test]
    fn compiles_variadic_c_ffi_with_promotions() {
        let source = r#"
            module demo;
            #[ffi(C)]
            unsafe extern "C" fn sum_ints(count: i32, ...) -> i32;
            #[ffi(C)]
            unsafe extern "C" fn sum_doubles(count: i32, ...) -> f64;
            fn main() -> i32 {
                let a = unsafe { sum_ints(3, 10, 20, 12) };
                let b = unsafe { sum_ints(2, 40 as u8, 2 as i8) };
                let c = unsafe { sum_doubles(2, 40.0, 2.0) };
                let d = unsafe { sum_doubles(2, 40.0 as f32, 2.0) };
                if a == 42 && b == 42 && c == 42.0 && d == 42.0 { 42 } else { 1 }
            }
        "#;
        let program = typed(source);
        let ir = crate::emit_llvm_ir(&program, &options()).expect("emit ir");
        assert!(ir.contains("declare i32 @sum_ints(i32, ...)"));
        assert!(ir.contains("declare double @sum_doubles(i32, ...)"));

        let dir = tempfile::tempdir().unwrap();
        let ir_object = dir.path().join("module.o");
        compile_ir_text_to_object(&ir, &options(), &ir_object).expect("compile module");
        let c_path = dir.path().join("variadic.c");
        std::fs::write(
            &c_path,
            r#"
            #include <stdarg.h>
            int sum_ints(int count, ...) {
                va_list args;
                va_start(args, count);
                int total = 0;
                for (int i = 0; i < count; i++) { total += va_arg(args, int); }
                va_end(args);
                return total;
            }
            double sum_doubles(int count, ...) {
                va_list args;
                va_start(args, count);
                double total = 0;
                for (int i = 0; i < count; i++) { total += va_arg(args, double); }
                va_end(args);
                return total;
            }
            "#,
        )
        .unwrap();
        let c_object = dir.path().join("variadic.o");
        let compiled = Command::new(clang_binary())
            .arg("-c")
            .arg(&c_path)
            .arg("-o")
            .arg(&c_object)
            .output()
            .expect("compile c variadics");
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let output = dir.path().join("program");
        link_object_files(&[ir_object, c_object], &output, &options()).expect("link");
        let result = Command::new(&output).output().expect("run");
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn compiles_c_callback_ffi() {
        let source = r#"
            module demo;
            #[ffi(C)]
            unsafe extern "C" fn apply(callback: fn(i32) -> i32, value: i32) -> i32;
            #[ffi(C)]
            unsafe extern "C" fn get_callback() -> fn(i32) -> i32;
            fn double(value: i32) -> i32 { value * 2 }
            fn main() -> i32 {
                let applied = unsafe { apply(double, 21) };
                let callback = unsafe { get_callback() };
                let returned = callback(14);
                if applied == 42 && returned == 42 { 42 } else { 1 }
            }
        "#;
        let program = typed(source);
        let ir = crate::emit_llvm_ir(&program, &options()).expect("emit ir");
        assert!(ir.contains("declare i32 @apply(ptr, i32)"));
        assert!(ir.contains("declare ptr @get_callback()"));

        let dir = tempfile::tempdir().unwrap();
        let ir_object = dir.path().join("module.o");
        compile_ir_text_to_object(&ir, &options(), &ir_object).expect("compile module");
        let c_path = dir.path().join("callback.c");
        std::fs::write(
            &c_path,
            r#"
            static int triple(int value) { return value * 3; }
            int apply(int (*callback)(int), int value) { return callback(value); }
            int (*get_callback(void))(int) { return triple; }
            "#,
        )
        .unwrap();
        let c_object = dir.path().join("callback.o");
        let compiled = Command::new(clang_binary())
            .arg("-c")
            .arg(&c_path)
            .arg("-o")
            .arg(&c_object)
            .output()
            .expect("compile c callbacks");
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let output = dir.path().join("program");
        link_object_files(&[ir_object, c_object], &output, &options()).expect("link");
        let result = Command::new(&output).output().expect("run");
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn exports_c_callback_functions() {
        let source = r#"
            module demo;
            #[ffi(C)]
            #[safety("callback must be a valid function pointer")]
            pub unsafe extern "C" fn apply(
                callback: fn(i32) -> i32,
                value: i32
            ) -> i32 {
                callback(value)
            }
        "#;
        let program = typed(source);
        let ir = crate::emit_llvm_ir(&program, &options()).expect("emit ir");
        assert!(ir.contains("define i32 @apply(ptr %arg0, i32 %arg1)"));

        let dir = tempfile::tempdir().unwrap();
        let ir_object = dir.path().join("module.o");
        compile_ir_text_to_object(&ir, &options(), &ir_object).expect("compile module");
        let c_path = dir.path().join("main.c");
        std::fs::write(
            &c_path,
            r#"
            static int increment(int value) { return value + 1; }
            extern int apply(int (*callback)(int), int value);
            int main(void) { return apply(increment, 41); }
            "#,
        )
        .unwrap();
        let c_object = dir.path().join("main.o");
        let compiled = Command::new(clang_binary())
            .arg("-c")
            .arg(&c_path)
            .arg("-o")
            .arg(&c_object)
            .output()
            .expect("compile c caller");
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let output = dir.path().join("program");
        link_object_files(&[ir_object, c_object], &output, &options()).expect("link");
        let result = Command::new(&output).output().expect("run");
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn compiles_c_ffi_abs() {
        let (code, _) = run(r#"
            module demo;
            #[ffi(C)]
            extern "C" fn abs(value: i32) -> i32;
            fn main() -> i32 { unsafe { abs(-42) } }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_associated_type_projection() {
        let (code, _) = run(r#"
            module demo;
            trait Container {
                type Item;
                fn get(&self) -> Self::Item;
            }
            struct IntBox { value: i32 }
            impl Container for IntBox {
                type Item = i32;
                fn get(&self) -> Self::Item { self.value }
            }
            fn unwrap<T: Container>(value: T) -> T::Item {
                value.get()
            }
            fn main() -> i32 {
                unwrap(IntBox { value: 42 })
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_generic_impl_associated_type() {
        let (code, _) = run(r#"
            module demo;
            trait Container {
                type Item;
                fn get(&self) -> Self::Item;
            }
            struct Wrapper<T> { value: T }
            impl<T> Container for Wrapper<T> {
                type Item = T;
                fn get(&self) -> Self::Item { self.value }
            }
            fn unwrap<T: Container>(value: T) -> T::Item {
                value.get()
            }
            fn main() -> i32 {
                unwrap(Wrapper<i32> { value: 42 })
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_multi_trait_dynamic_dispatch() {
        let (code, _) = run(r#"
            module demo;
            trait Left { fn left(&self) -> i32; }
            trait Right { fn right(&self) -> i32; }
            struct Pair { a: i32, b: i32 }
            impl Left for Pair { fn left(&self) -> i32 { self.a } }
            impl Right for Pair { fn right(&self) -> i32 { self.b } }
            fn sum(value: &dyn Left + Right) -> i32 {
                value.left() + value.right()
            }
            fn main() -> i32 {
                let pair = Pair { a: 40, b: 2 };
                sum(&pair)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_trait_object_upcast() {
        let (code, _) = run(r#"
            module demo;
            trait Left { fn left(&self) -> i32; }
            trait Right { fn right(&self) -> i32; }
            struct Pair { a: i32, b: i32 }
            impl Left for Pair { fn left(&self) -> i32 { self.a } }
            impl Right for Pair { fn right(&self) -> i32 { self.b } }
            fn read(value: &dyn Left) -> i32 { value.left() }
            fn both(value: &dyn Left + Right) -> i32 {
                let up: &dyn Left = value;
                read(up) + value.right()
            }
            fn main() -> i32 {
                let pair = Pair { a: 40, b: 2 };
                both(&pair)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_mutable_dynamic_dispatch() {
        let (code, _) = run(r#"
            module demo;
            trait Counter { fn bump(&mut self) -> i32; }
            struct Value { n: i32 }
            impl Counter for Value {
                fn bump(&mut self) -> i32 { self.n = self.n + 1; self.n }
            }
            fn read(value: &mut dyn Counter) -> i32 { value.bump() }
            fn main() -> i32 {
                var value = Value { n: 41 };
                read(&mut value)
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_dyn_coercion_in_fields_and_returns() {
        let (code, _) = run(r#"
            module demo;
            trait Describe { fn value(&self) -> i32; }
            struct User { id: i32 }
            impl Describe for User {
                fn value(&self) -> i32 { self.id }
            }
            struct Holder { item: &dyn Describe }
            fn as_dyn(value: &User) -> &dyn Describe { value }
            fn main() -> i32 {
                let user = User { id: 42 };
                let holder = Holder { item: as_dyn(&user) };
                holder.item.value()
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_runtime_effect_handlers() {
        let (code, _) = run(r#"
            module demo;
            effect Network { fn get(url: String) -> i32; }
            struct Mock { value: i32 }
            impl Network for Mock {
                fn get(&self, url: String) -> i32 { self.value }
            }
            fn fetch() -> i32 !{Network} { Network.get("x") }
            fn main() -> i32 {
                handle Network with Mock { value: 42 } {
                    fetch()
                }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_nested_effect_handlers() {
        let (code, _) = run(r#"
            module demo;
            effect Network { fn get(url: String) -> i32; }
            struct Outer { value: i32 }
            struct Inner { value: i32 }
            impl Network for Outer { fn get(&self, url: String) -> i32 { self.value } }
            impl Network for Inner { fn get(&self, url: String) -> i32 { self.value } }
            fn main() -> i32 {
                handle Network with Outer { value: 1 } {
                    handle Network with Inner { value: 42 } {
                        Network.get("x")
                    }
                }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn missing_effect_handler_traps_at_runtime() {
        let (code, stdout) = run(r#"
            module demo;
            effect Network { fn get(url: String) -> i32; }
            struct Mock { value: i32 }
            impl Network for Mock {
                fn get(&self, url: String) -> i32 { self.value }
            }
            fn fetch() -> i32 !{Network} { Network.get("x") }
            fn main() -> i32 { fetch() }
            "#);
        assert_ne!(code, 0);
        assert!(stdout.contains("missing effect handler"));
    }

    #[test]
    fn compiles_async_function_without_await() {
        let (code, _) = run(r#"
            module demo;
            async fn value() -> i32 { 42 }
            fn main() -> i32 { value() }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_async_state_machine_with_suspension() {
        let (code, _) = run(r#"
            module demo;
            async fn step(value: i32) -> i32 {
                await yield_now();
                value + 1
            }
            async fn outer() -> i32 {
                let first = await step(40);
                let second = await step(first);
                second
            }
            fn main() -> i32 { outer() }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_spawned_tasks_with_threaded_executor() {
        let (code, _) = run(r#"
            module demo;
            async fn work(value: i32) -> i32 {
                await yield_now();
                value + 1
            }
            async fn main() -> i32 {
                let first = spawn(work(40));
                let second = spawn(work(1));
                let a = await first;
                let b = await second;
                a + b - 1
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_multishot_effect_continuation() {
        let (code, _) = run(r#"
            module demo;
            effect Choose { fn choose() -> i32; }
            struct Handler {}
            impl Choose for Handler {
                fn choose(&self) -> i32 {
                    let a = resume(1);
                    let b = resume(2);
                    a + b
                }
            }
            fn main() -> i32 {
                handle Choose with Handler {} {
                    let x = Choose.choose();
                    x * 10
                }
            }
            "#);
        assert_eq!(code, 30);
    }

    #[test]
    fn propagates_multishot_effect_through_a_function() {
        let (code, _) = run(r#"
            module demo;
            effect Choose { fn choose() -> i32; }
            struct Handler {}
            impl Choose for Handler {
                fn choose(&self) -> i32 { resume(1) + resume(2) }
            }
            fn helper() -> i32 { Choose.choose() }
            fn main() -> i32 {
                handle Choose with Handler {} {
                    helper() * 10
                }
            }
            "#);
        assert_eq!(code, 30);
    }

    #[test]
    fn resumes_multishot_operation_with_arguments() {
        let (code, _) = run(r#"
            module demo;
            effect Choose { fn choose(n: i32) -> i32; }
            struct Handler {}
            impl Choose for Handler {
                fn choose(&self, n: i32) -> i32 {
                    resume(n) + resume(n + 1)
                }
            }
            fn main() -> i32 {
                handle Choose with Handler {} {
                    Choose.choose(1) * 10
                }
            }
            "#);
        assert_eq!(code, 30);
    }

    #[test]
    fn dispatches_nested_multishot_operations() {
        let (code, _) = run(r#"
            module demo;
            effect Ask { fn ask(tag: i32) -> i32; }
            struct Handler {}
            impl Ask for Handler {
                fn ask(&self, tag: i32) -> i32 {
                    if tag == 0 { resume(1) } else { resume(2) }
                }
            }
            fn main() -> i32 {
                handle Ask with Handler {} {
                    let a = Ask.ask(0);
                    let b = Ask.ask(1);
                    a + b
                }
            }
            "#);
        assert_eq!(code, 3);
    }

    #[test]
    fn runs_two_multishot_handles_in_sequence() {
        let (code, _) = run(r#"
            module demo;
            effect Choose { fn choose() -> i32; }
            struct Handler {}
            impl Choose for Handler {
                fn choose(&self) -> i32 { resume(1) + resume(2) }
            }
            fn main() -> i32 {
                let first = handle Choose with Handler {} { Choose.choose() };
                let second = handle Choose with Handler {} { Choose.choose() };
                first + second
            }
            "#);
        assert_eq!(code, 6);
    }

    #[test]
    fn multishot_snapshots_do_not_replay_prior_side_effects() {
        let (code, _) = run(r#"
            module demo;
            effect Choose { fn choose() -> i32; }
            struct Handler {}
            impl Choose for Handler {
                fn choose(&self) -> i32 { resume(1) + resume(2) }
            }
            fn main() -> i32 {
                let answer = handle Choose with Handler {} {
                    let mut local = 0;
                    local = local + 1;
                    let value = Choose.choose();
                    local = local + 10;
                    local + value
                };
                answer
            }
            "#);
        // Each resume restores `local == 1`; the pre-yield increment runs once.
        // Resume results are 12 and 13, so the handler returns 25.
        assert_eq!(code, 25);
    }

    #[test]
    fn compiles_multishot_with_captured_locals() {
        let (code, _) = run(r#"
            module demo;
            effect Choose { fn choose() -> i32; }
            struct Handler {}
            impl Choose for Handler {
                fn choose(&self) -> i32 {
                    resume(1) + resume(2)
                }
            }
            fn main() -> i32 {
                let outside = 5;
                handle Choose with Handler {} {
                    let x = Choose.choose();
                    x * outside
                }
            }
            "#);
        assert_eq!(code, 15);
    }

    #[test]
    fn compiles_multishot_with_scalar_result_types() {
        let (code, _) = run(r#"
            module demo;
            effect Ask { fn ask() -> bool; }
            struct Handler {}
            impl Ask for Handler {
                fn ask(&self) -> bool {
                    resume(true) && !resume(false)
                }
            }
            fn main() -> i32 {
                let answer = handle Ask with Handler {} {
                    Ask.ask()
                };
                if answer { 42 } else { 0 }
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn work_stealing_executor_starts_multiple_workers() {
        let (code, _) = run("module demo; fn main() -> i32 { executor_workers() }");
        assert!(code >= 2, "expected a worker pool, got {code}");
    }

    #[test]
    fn work_stealing_executor_runs_and_drops_many_tasks() {
        let (code, _) = run(r#"
            module demo;
            async fn work(value: i32) -> i32 {
                await yield_now();
                value + 1
            }
            async fn main() -> i32 {
                let a = spawn(work(1));
                let b = spawn(work(2));
                let c = spawn(work(3));
                let d = spawn(work(4));
                let sum = (await a) + (await b) + (await c) + (await d);
                let pending = executor_pending();
                let dropped = executor_dropped();
                assert_eq_i32(pending, 0);
                assert_eq_i32(dropped, 4);
                sum
            }
            "#);
        assert_eq!(code, 14);
    }

    #[test]
    fn cancel_runs_task_async_drop() {
        let (code, _) = run(r#"
            module demo;
            async fn work() -> i32 {
                await yield_now();
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                cancel(task);
                executor_dropped()
            }
            "#);
        assert_eq!(code, 1);
    }

    #[test]
    fn executor_shutdown_drops_outstanding_task_state() {
        let (code, _) = run(r#"
            module demo;
            async fn work() -> i32 {
                await yield_now();
                1
            }
            fn main() -> i32 {
                let _task = spawn(work());
                executor_shutdown()
            }
            "#);
        assert_eq!(code, 1);
    }

    #[test]
    fn spawn_after_executor_shutdown_is_rejected() {
        let (code, _) = run(r#"
            module demo;
            async fn work() -> i32 { 1 }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = task;
                let _ = executor_shutdown();
                let second = spawn(work());
                let _ = second;
                0
            }
            "#);
        assert_eq!(code, 108);
    }

    #[test]
    fn executor_shutdown_from_a_worker_is_rejected() {
        let (code, _) = run(r#"
            module demo;
            async fn work() -> i32 { executor_shutdown() }
            async fn main() -> i32 {
                let task = spawn(work());
                await task
            }
            "#);
        assert_eq!(code, 109);
    }

    #[test]
    fn compiles_effectful_spawned_task() {
        let (code, _) = run(r#"
            module demo;
            effect Network { fn get() -> i32; }
            struct Mock { value: i32 }
            impl Network for Mock { fn get(&self) -> i32 { self.value } }
            async fn work() -> i32 {
                handle Network with Mock { value: 42 } {
                    Network.get()
                }
            }
            async fn main() -> i32 {
                let task = spawn(work());
                await task
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn isolates_effect_handlers_per_task_thread() {
        let (code, _) = run(r#"
            module demo;
            effect Network { fn get() -> i32; }
            struct Mock { value: i32 }
            impl Network for Mock { fn get(&self) -> i32 { self.value } }
            async fn work(value: i32) -> i32 {
                handle Network with Mock { value } {
                    Network.get()
                }
            }
            async fn main() -> i32 {
                let first = spawn(work(2));
                let second = spawn(work(3));
                let a = await first;
                let b = await second;
                let main_value = handle Network with Mock { value: 1 } {
                    Network.get()
                };
                a + b + main_value
            }
            "#);
        assert_eq!(code, 6);
    }

    #[test]
    fn cancels_a_spawned_task_safely() {
        let (code, _) = run(r#"
            module demo;
            async fn work(value: i32) -> i32 {
                await yield_now();
                value
            }
            async fn main() -> i32 {
                let task = spawn(work(1));
                cancel(task);
                42
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_async_main() {
        let (code, _) = run(r#"
            module demo;
            async fn main() -> i32 {
                await yield_now();
                42
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn emits_pollable_async_state_machine() {
        let program = typed(
            r#"
            module demo;
            async fn step() -> i32 {
                await yield_now();
                42
            }
            fn main() -> i32 { step() }
            "#,
        );
        let ir = emit_llvm_ir(&program, &options()).unwrap();
        assert!(ir.contains("define ptr @saq_demo_step_create()"));
        assert!(ir.contains("define i32 @saq_demo_step_poll(ptr %task)"));
        assert!(ir.contains("define void @saq_demo_step_destroy(ptr %task)"));
        assert!(ir.contains("define i32 @saq_demo_step_result(ptr %task)"));
        assert!(ir.contains("ret i32 0"));
    }

    #[test]
    fn compiles_trait_bound_dispatch() {
        let (code, _) = run(r#"
            module demo;
            trait Display { fn show(&self) -> i32; }
            struct User { id: i32 }
            impl Display for User {
                fn show(&self) -> i32 { self.id }
            }
            fn show_it<T: Display>(value: T) -> i32 { value.show() }
            fn main() -> i32 { show_it(User { id: 42 }) }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_bounds_with_generic_impls() {
        let (code, _) = run(r#"
            module demo;
            trait Show { fn value(&self) -> i32; }
            struct Pair<T> { a: T, b: T }
            impl<T> Show for Pair<T> {
                fn value(&self) -> i32 { 42 }
            }
            fn show<T: Show>(value: T) -> i32 { value.value() }
            fn main() -> i32 { show(Pair { a: 1, b: 2 }) }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_print_builtins() {
        let (code, stdout) = run(r#"
            module demo;
            fn main() -> i32 {
                println_i32(7);
                print_str("saqima");
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "7\nsaqima");
    }

    #[test]
    fn compiles_async_functions_with_sync_await() {
        let (code, _) = run(r#"
            module demo;
            effect Network { fn get() -> i32; }
            async fn fetch() -> i32 !{Network} { 1 }
            async fn wrapper() -> i32 !{Network} { await fetch() }
            fn main() -> i32 { wrapper() }
            "#);
        assert_eq!(code, 1);
    }

    #[test]
    fn compiles_generic_monomorphization() {
        let (code, _) = run(r#"
            module demo;
            fn identity<T>(value: T) -> T { value }
            fn twice<T>(value: T) -> T { identity(value) }
            fn main() -> i32 { twice(42) }
            "#);
        assert_eq!(code, 42);
    }
    #[test]
    fn cancel_runs_user_async_drop() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            async fn work(resource: Resource) -> i32 {
                await yield_now();
                let _ = resource.value;
                1
            }
            fn main() -> i32 {
                let resource = Resource { value: 40 };
                let task = spawn(work(resource));
                cancel(task);
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n41\n");
    }

    #[test]
    fn completed_task_runs_user_async_drop() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            async fn work(resource: Resource) -> i32 {
                await yield_now();
                let _ = resource.value;
                1
            }
            fn main() -> i32 {
                let resource = Resource { value: 40 };
                let task = spawn(work(resource));
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n41\n");
    }

    #[test]
    fn executor_shutdown_runs_user_async_drop() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            async fn work(resource: Resource) -> i32 {
                await yield_now();
                let _ = resource.value;
                1
            }
            fn main() -> i32 {
                let resource = Resource { value: 40 };
                let _task = spawn(work(resource));
                executor_shutdown();
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n41\n");
    }
    #[test]
    fn completed_task_runs_local_async_drop() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            async fn work() -> i32 {
                let resource = Resource { value: 40 };
                await yield_now();
                let _ = resource.value;
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n41\n");
    }

    #[test]
    fn moved_local_is_not_dropped_twice() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            async fn consume(resource: Resource) -> i32 {
                await yield_now();
                let _ = resource.value;
                1
            }
            async fn work() -> i32 {
                let resource = Resource { value: 40 };
                await consume(resource)
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n41\n");
    }

    #[test]
    fn cancellation_before_a_move_still_drops_the_local() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            async fn consume(resource: Resource) -> i32 {
                let _ = resource.value;
                1
            }
            async fn work(resource: Resource) -> i32 {
                await yield_now();
                await consume(resource)
            }
            fn main() -> i32 {
                let resource = Resource { value: 40 };
                let task = spawn(work(resource));
                cancel(task);
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n41\n");
    }

    #[test]
    fn field_drop_glue_drops_droppable_struct_fields() {
        let (code, stdout) = run(r#"
            module demo;
            struct Inner { value: i32 }
            impl Drop for Inner {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            struct Outer { inner: Inner, tag: i32 }
            async fn work() -> i32 {
                let outer = Outer { inner: Inner { value: 40 }, tag: 7 };
                await yield_now();
                let _ = outer.tag;
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n41\n");
    }

    #[test]
    fn generic_struct_field_drop_glue_is_instantiated() {
        let (code, stdout) = run(r#"
            module demo;
            struct Inner { value: i32 }
            impl Drop for Inner {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            struct Holder<T> { value: T }
            async fn work() -> i32 {
                let holder: Holder<Inner> = Holder { value: Inner { value: 40 } };
                await yield_now();
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n");
    }

    #[test]
    fn generic_drop_impl_is_monomorphized() {
        let (code, stdout) = run(r#"
            module demo;
            struct Wrapper<T> { value: T }
            impl<T> Drop for Wrapper<T> {
                async fn drop(&mut self) {
                    println_i32(41);
                    await yield_now();
                    println_i32(42);
                }
            }
            async fn work() -> i32 {
                let wrapper: Wrapper<i32> = Wrapper { value: 40 };
                await yield_now();
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "41\n42\n");
    }

    #[test]
    fn structured_scope_joins_spawned_tasks() {
        let (code, stdout) = run(r#"
            module demo;
            async fn step() -> i32 {
                await yield_now();
                println_i32(7);
                1
            }
            async fn work() -> i32 {
                scope {
                    let task = spawn(step());
                    1
                }
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "7\n");
    }

    #[test]
    fn structured_scope_parent_cancel_propagates() {
        let (code, _) = run(r#"
            module demo;
            async fn child(flag: u64) -> i32 {
                mutex_i32_set(flag, 1);
                var i = 0;
                while i < 1000000 {
                    await yield_now();
                    i = i + 1;
                }
                0
            }
            async fn work(flag: u64) -> i32 {
                scope {
                    let task = spawn(child(flag));
                    1
                }
            }
            fn main() -> i32 {
                let flag = mutex_i32_new(0);
                let task = spawn(work(flag));
                while mutex_i32_get(flag) == 0 {
                }
                cancel(task);
                mutex_i32_free(flag);
                0
            }
            "#);
        assert_eq!(code, 0);
    }

    #[test]
    fn structured_scope_parent_cancel_runs_drop_glue() {
        let (code, stdout) = run(r#"
            module demo;
            struct Guard { value: i32 }
            impl Drop for Guard {
                fn drop(&mut self) {
                    println_str("dropped");
                    println_i32(self.value);
                }
            }
            async fn child(flag: u64) -> i32 {
                let guard = Guard { value: 7 };
                mutex_i32_set(flag, 1);
                var i = 0;
                while i < 1000000 {
                    await yield_now();
                    i = i + 1;
                }
                let _ = guard.value;
                0
            }
            async fn work(flag: u64) -> i32 {
                scope {
                    let task = spawn(child(flag));
                    1
                }
            }
            fn main() -> i32 {
                let flag = mutex_i32_new(0);
                let task = spawn(work(flag));
                while mutex_i32_get(flag) == 0 {
                }
                cancel(task);
                mutex_i32_free(flag);
                0
            }
            "#);
        assert_eq!(code, 0);
        assert!(
            stdout.contains(
                "dropped
7
"
            ),
            "{stdout:?}"
        );
    }

    #[test]
    fn structured_scope_await_and_mid_suspension_cancel() {
        let (code, _) = run(r#"
            module demo;
            async fn child(flag: u64) -> i32 {
                mutex_i32_set(flag, 1);
                var i = 0;
                while i < 100000 {
                    await yield_now();
                    i = i + 1;
                }
                mutex_i32_set(flag, 2);
                0
            }
            async fn work(ready: u64, flag: u64) -> i32 {
                scope {
                    let _task = spawn(child(flag));
                    mutex_i32_set(ready, 1);
                    await yield_now();
                    0
                }
            }
            fn main() -> i32 {
                let ready = mutex_i32_new(0);
                let flag = mutex_i32_new(0);
                let task = spawn(work(ready, flag));
                while mutex_i32_get(ready) == 0 {
                }
                while mutex_i32_get(flag) == 0 {
                }
                cancel(task);
                let value = mutex_i32_get(flag);
                mutex_i32_free(flag);
                mutex_i32_free(ready);
                value
            }
            "#);
        assert_eq!(code, 1);
    }

    #[test]
    fn structured_scope_await_if_match_for() {
        let (code, _) = run(r#"
            module demo;
            async fn work() -> i32 {
                var sum = 0;
                if 1 == 1 {
                    await yield_now();
                    sum = sum + 1;
                }
                match 7 {
                    7 => {
                        await yield_now();
                        sum = sum + 2;
                    },
                    _ => {
                        sum = sum + 100;
                    },
                }
                for x in [1, 2, 3] {
                    await yield_now();
                    sum = sum + x;
                }
                sum
            }
            fn main() -> i32 {
                let task = spawn(work());
                var value = -1;
                while value < 0 {
                    value = task_try_result_i32(&task) as i32;
                }
                value
            }
            "#);
        assert_eq!(code, 9);
    }

    #[test]
    fn structured_scope_cancel_inside_if() {
        let (code, _) = run(r#"
            module demo;
            async fn child(flag: u64, rx: u64) -> i32 {
                mutex_i32_set(flag, 1);
                var value = mpsc_i32_try_recv(rx);
                while value < 0 {
                    await yield_now();
                    value = mpsc_i32_try_recv(rx);
                }
                mutex_i32_set(flag, 2);
                0
            }
            async fn work(ready: u64, flag: u64, rx: u64) -> i32 {
                scope {
                    let _task = spawn(child(flag, rx));
                    mutex_i32_set(ready, 1);
                    if 1 == 1 {
                        await yield_now();
                    }
                    0
                }
            }
            fn main() -> i32 {
                let ready = mutex_i32_new(0);
                let flag = mutex_i32_new(0);
                let channel = mpsc_i32_new();
                let task = spawn(work(ready, flag, channel));
                while mutex_i32_get(ready) == 0 {
                }
                while mutex_i32_get(flag) == 0 {
                }
                cancel(task);
                let value = mutex_i32_get(flag);
                mpsc_i32_free(channel);
                mutex_i32_free(flag);
                mutex_i32_free(ready);
                value
            }
            "#);
        assert_eq!(code, 1);
    }

    #[test]
    fn structured_scope_cancel_inside_for() {
        let (code, _) = run(r#"
            module demo;
            async fn child(flag: u64, rx: u64) -> i32 {
                mutex_i32_set(flag, 1);
                var value = mpsc_i32_try_recv(rx);
                while value < 0 {
                    await yield_now();
                    value = mpsc_i32_try_recv(rx);
                }
                mutex_i32_set(flag, 2);
                0
            }
            async fn work(ready: u64, flag: u64, rx: u64) -> i32 {
                scope {
                    let _task = spawn(child(flag, rx));
                    mutex_i32_set(ready, 1);
                    for x in [1, 2, 3] {
                        await yield_now();
                    }
                    0
                }
            }
            fn main() -> i32 {
                let ready = mutex_i32_new(0);
                let flag = mutex_i32_new(0);
                let channel = mpsc_i32_new();
                let task = spawn(work(ready, flag, channel));
                while mutex_i32_get(ready) == 0 {
                }
                while mutex_i32_get(flag) == 0 {
                }
                cancel(task);
                let value = mutex_i32_get(flag);
                mpsc_i32_free(channel);
                mutex_i32_free(flag);
                mutex_i32_free(ready);
                value
            }
            "#);
        assert_eq!(code, 1);
    }

    #[test]
    fn structured_scope_returns_its_block_value() {
        let (code, _) = run(r#"
            module demo;
            fn main() -> i32 {
                let value = scope { 42 };
                value
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn assigning_over_a_local_drops_the_old_value() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            async fn work() -> i32 {
                var value = Resource { value: 1 };
                value = Resource { value: 2 };
                await yield_now();
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "1\n2\n");
    }

    #[test]
    fn enum_payload_async_drop_glue_runs_for_the_active_variant() {
        let (code, stdout) = run(r#"
            module demo;
            struct Inner { value: i32 }
            impl Drop for Inner {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            enum Maybe { None, Some(Inner) }
            async fn work() -> i32 {
                let value = Maybe::Some(Inner { value: 40 });
                await yield_now();
                let _ = value;
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n");
    }

    #[test]
    fn generic_enum_payload_async_drop_is_instantiated() {
        let (code, stdout) = run(r#"
            module demo;
            struct Inner { value: i32 }
            impl Drop for Inner {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            enum Maybe<T> { None, Some(T) }
            async fn work() -> i32 {
                let value: Maybe<Inner> = Maybe::Some(Inner { value: 40 });
                await yield_now();
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n");
    }

    #[test]
    fn locals_drop_in_reverse_declaration_order() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            async fn work() -> i32 {
                let first = Resource { value: 1 };
                let second = Resource { value: 2 };
                await yield_now();
                let _ = first.value;
                let _ = second.value;
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "2\n1\n");
    }

    #[test]
    fn conditional_move_is_path_sensitive() {
        let (code, stdout) = run(r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            async fn consume(resource: Resource) -> i32 {
                let _ = resource.value;
                1
            }
            async fn idle() -> i32 { 0 }
            async fn work(flag: bool) -> i32 {
                let resource = Resource { value: 40 };
                let task = if flag {
                    spawn(consume(resource))
                } else {
                    spawn(idle())
                };
                await task
            }
            fn main() -> i32 {
                let first = spawn(work(true));
                let _ = await first;
                let second = spawn(work(false));
                let _ = await second;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n40\n");
    }

    #[test]
    fn moving_a_field_clears_the_owner_ownership_flag() {
        let (code, stdout) = run(r#"
            module demo;
            struct Inner { value: i32 }
            impl Drop for Inner {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            struct Outer { inner: Inner, tag: i32 }
            async fn work() -> i32 {
                let outer = Outer { inner: Inner { value: 40 }, tag: 7 };
                let inner = outer.inner;
                await yield_now();
                inner.value
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#);
        assert_eq!(code, 0);
        assert_eq!(stdout, "40\n");
    }

    #[test]
    fn result_async_drop_glue_is_generated() {
        let program = typed(
            r#"
            module demo;
            struct Resource { value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            async fn make() -> Resource {
                Resource { value: 50 }
            }
            fn main() -> i32 { 0 }
            "#,
        );
        let ir = emit_llvm_ir(&program, &options()).unwrap();
        assert!(ir.contains("define void @saq_demo_make_destroy"));
        assert!(ir.contains("@saq_demo_Resource__drop_create"));
        assert!(ir.contains("define %struct.Resource @saq_demo_make_result"));
        assert!(ir.contains("and i32"));
    }
    #[test]
    fn compiles_method_bearing_disjoint_concrete_impls_statically() {
        let (code, _) = run(r#"
            module demo;
            trait Show { fn show(&self) -> i32; }
            struct Wrapper<T> { value: T }
            impl Show for Wrapper<i32> {
                fn show(&self) -> i32 { self.value }
            }
            impl Show for Wrapper<bool> {
                fn show(&self) -> i32 { if self.value { 2 } else { 0 } }
            }
            fn main() -> i32 {
                let number = Wrapper { value: 40 };
                let flag = Wrapper { value: true };
                number.show() + flag.show()
            }
            "#);
        assert_eq!(code, 42);
    }

    #[test]
    fn compiles_method_bearing_disjoint_concrete_impls_dynamically() {
        let (code, _) = run(r#"
            module demo;
            trait Show { fn show(&self) -> i32; }
            struct Wrapper<T> { value: T }
            impl Show for Wrapper<i32> {
                fn show(&self) -> i32 { self.value }
            }
            impl Show for Wrapper<bool> {
                fn show(&self) -> i32 { if self.value { 2 } else { 0 } }
            }
            fn read(value: &dyn Show) -> i32 { value.show() }
            fn main() -> i32 {
                let number = Wrapper { value: 40 };
                let flag = Wrapper { value: true };
                read(&number) + read(&flag)
            }
            "#);
        assert_eq!(code, 42);
    }
}
