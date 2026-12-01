//! Hover and signature-help extraction from typed HIR.
//!
//! Hover uses the checked `TypedProgram` for local types and signatures; the
//! AST symbol index only identifies the name under the cursor. Signature help
//! walks typed expressions to find the innermost call containing the cursor and
//! the active argument.

use saqima_common::Span;
use saqima_typeck::{
    FnSig, Ty, TypedArm, TypedBlock, TypedExpr, TypedExprKind, TypedFunction, TypedProgram,
    TypedStmt,
};

use crate::symbols::SymbolKind;

pub(crate) fn hover(
    program: &TypedProgram,
    name: &str,
    offset: usize,
    kind: SymbolKind,
) -> Option<String> {
    let enclosing = program
        .functions
        .values()
        .chain(program.methods.values())
        .find(|function| function.span.start <= offset && offset <= function.span.end);

    if matches!(kind, SymbolKind::Variable | SymbolKind::Parameter) {
        if let Some(function) = enclosing {
            if let Some(local) = function
                .locals
                .iter()
                .rev()
                .find(|local| local.name == name)
            {
                let mutable = if local.mutable { "mut " } else { "" };
                return Some(format!("let {mutable}{name}: {}", local.ty.display()));
            }
        }
    }

    match kind {
        SymbolKind::Function => program
            .functions
            .get(name)
            .map(typed_function_label)
            .or_else(|| {
                program
                    .externals
                    .get(name)
                    .map(|signature| fn_sig_label(signature, 0))
            }),
        SymbolKind::Method => program
            .methods
            .iter()
            .find(|(key, _)| {
                key.rsplit_once("::")
                    .is_some_and(|(_, method)| method == name)
            })
            .map(|(_, function)| typed_function_label(function))
            .or_else(|| {
                program
                    .external_methods
                    .iter()
                    .find(|(key, _)| {
                        key.rsplit_once("::")
                            .is_some_and(|(_, method)| method == name)
                    })
                    .map(|(_, signature)| fn_sig_label(signature, 1))
            })
            .or_else(|| {
                program
                    .trait_methods
                    .values()
                    .find_map(|methods| methods.get(name))
                    .map(|signature| fn_sig_label(signature, 1))
            }),
        SymbolKind::Struct => program.structs.get(name).map(|info| {
            let fields = info
                .fields
                .iter()
                .map(|field| format!("{}: {}", field.name, field.ty.display()))
                .collect::<Vec<_>>()
                .join(", ");
            if fields.is_empty() {
                format!("struct {name}")
            } else {
                format!("struct {name} {{ {fields} }}")
            }
        }),
        SymbolKind::Enum => program.enums.get(name).map(|info| {
            let variants = info
                .variants
                .iter()
                .map(|variant| {
                    if variant.fields.is_empty() {
                        variant.name.clone()
                    } else {
                        format!(
                            "{}({})",
                            variant.name,
                            variant
                                .fields
                                .iter()
                                .map(Ty::display)
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            if variants.is_empty() {
                format!("enum {name}")
            } else {
                format!("enum {name} {{ {variants} }}")
            }
        }),
        SymbolKind::Field => program.structs.values().find_map(|info| {
            info.fields
                .iter()
                .find(|field| field.name == name)
                .map(|field| {
                    format!(
                        "field {}::{}: {}",
                        info.name,
                        field.name,
                        field.ty.display()
                    )
                })
        }),
        SymbolKind::Variant => program.enums.values().find_map(|info| {
            info.variants
                .iter()
                .find(|variant| variant.name == name)
                .map(|variant| {
                    if variant.fields.is_empty() {
                        format!("variant {}::{}", info.name, variant.name)
                    } else {
                        format!(
                            "variant {}::{}({})",
                            info.name,
                            variant.name,
                            variant
                                .fields
                                .iter()
                                .map(Ty::display)
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    }
                })
        }),
        SymbolKind::Variable | SymbolKind::Parameter => None,
        SymbolKind::Trait
        | SymbolKind::Effect
        | SymbolKind::Const
        | SymbolKind::TypeAlias
        | SymbolKind::AssocType => None,
    }
}

fn typed_function_label(function: &TypedFunction) -> String {
    typed_function_label_skip(function, 0)
}

fn typed_function_label_skip(function: &TypedFunction, skip: usize) -> String {
    let mut out = String::new();
    if function.is_async {
        out.push_str("async ");
    }
    out.push_str("fn ");
    out.push_str(&function.name);
    if !function.generic_params.is_empty() {
        out.push('<');
        out.push_str(&function.generic_params.join(", "));
        out.push('>');
    }
    out.push('(');
    out.push_str(
        &function
            .params
            .iter()
            .skip(skip)
            .map(|param| format!("{}: {}", param.name, param.ty.display()))
            .collect::<Vec<_>>()
            .join(", "),
    );
    out.push(')');
    if function.ret != Ty::Unit {
        out.push_str(" -> ");
        out.push_str(&function.ret.display());
    }
    if !function.effects.is_empty() {
        out.push_str(" !{");
        out.push_str(
            &function
                .effects
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push('}');
    }
    out
}

fn fn_sig_label(signature: &FnSig, skip: usize) -> String {
    let mut out = String::new();
    if signature.is_async {
        out.push_str("async ");
    }
    out.push_str("fn ");
    out.push_str(&signature.name);
    if !signature.generic_params.is_empty() {
        out.push('<');
        out.push_str(&signature.generic_params.join(", "));
        out.push('>');
    }
    out.push('(');
    out.push_str(
        &signature
            .params
            .iter()
            .skip(skip)
            .enumerate()
            .map(|(index, ty)| format!("arg{}: {}", index + skip, ty.display()))
            .collect::<Vec<_>>()
            .join(", "),
    );
    out.push(')');
    if signature.ret != Ty::Unit {
        out.push_str(" -> ");
        out.push_str(&signature.ret.display());
    }
    if !signature.effects.is_empty() {
        out.push_str(" !{");
        out.push_str(
            &signature
                .effects
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push('}');
    }
    out
}

pub(crate) struct SignatureHelp {
    pub label: String,
    pub parameters: Vec<String>,
    pub active_parameter: usize,
}

pub(crate) fn signature_help(program: &TypedProgram, offset: usize) -> Option<SignatureHelp> {
    let mut best: Option<(usize, SignatureHelp)> = None;
    for function in program.functions.values().chain(program.methods.values()) {
        if function.span.start <= offset && offset <= function.span.end {
            visit_block(&function.body, offset, program, &mut best);
        }
    }
    best.map(|(_, help)| help)
}

fn visit_block(
    block: &TypedBlock,
    offset: usize,
    program: &TypedProgram,
    best: &mut Option<(usize, SignatureHelp)>,
) {
    for stmt in &block.stmts {
        match stmt {
            TypedStmt::Let { init, .. } => {
                if let Some(init) = init {
                    visit_expr(init, offset, program, best);
                }
            }
            TypedStmt::Expr(expr) => visit_expr(expr, offset, program, best),
            TypedStmt::While { cond, body, .. } => {
                visit_expr(cond, offset, program, best);
                visit_block(body, offset, program, best);
            }
            TypedStmt::Loop { body, .. } => visit_block(body, offset, program, best),
            TypedStmt::For { iter, body, .. } => {
                visit_expr(iter, offset, program, best);
                visit_block(body, offset, program, best);
            }
            TypedStmt::Return(value, _) => {
                if let Some(value) = value {
                    visit_expr(value, offset, program, best);
                }
            }
            TypedStmt::Break(_) | TypedStmt::Continue(_) => {}
        }
    }
    if let Some(tail) = &block.tail {
        visit_expr(tail, offset, program, best);
    }
}

fn visit_expr(
    expr: &TypedExpr,
    offset: usize,
    program: &TypedProgram,
    best: &mut Option<(usize, SignatureHelp)>,
) {
    if expr.span.start <= offset && offset <= expr.span.end {
        if let Some(help) = call_help(expr, offset, program) {
            let length = expr.span.len();
            if best.as_ref().is_none_or(|(current, _)| length <= *current) {
                *best = Some((length, help));
            }
        }
    }
    match &expr.kind {
        TypedExprKind::Call { args, .. }
        | TypedExprKind::EffectCall { args, .. }
        | TypedExprKind::Builtin { args, .. } => {
            for arg in args {
                visit_expr(arg, offset, program, best);
            }
        }
        TypedExprKind::IndirectCall { callee, args } => {
            visit_expr(callee, offset, program, best);
            for arg in args {
                visit_expr(arg, offset, program, best);
            }
        }
        TypedExprKind::DynamicCall { receiver, args, .. } => {
            visit_expr(receiver, offset, program, best);
            for arg in args {
                visit_expr(arg, offset, program, best);
            }
        }
        TypedExprKind::DynCoerce { expr, .. }
        | TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Field { base: expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::CancelTask { task: expr }
        | TypedExprKind::Resume { value: expr }
        | TypedExprKind::Try { expr, .. } => visit_expr(expr, offset, program, best),
        TypedExprKind::SpawnTask { call, .. } => visit_expr(call, offset, program, best),
        TypedExprKind::Binary { lhs, rhs, .. } => {
            visit_expr(lhs, offset, program, best);
            visit_expr(rhs, offset, program, best);
        }
        TypedExprKind::Assign { target, value } => {
            visit_expr(target, offset, program, best);
            visit_expr(value, offset, program, best);
        }
        TypedExprKind::Index { base, index } => {
            visit_expr(base, offset, program, best);
            visit_expr(index, offset, program, best);
        }
        TypedExprKind::Array(items) => {
            for item in items {
                visit_expr(item, offset, program, best);
            }
        }
        TypedExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                visit_expr(value, offset, program, best);
            }
        }
        TypedExprKind::EnumInit { fields, .. } => {
            for value in fields {
                visit_expr(value, offset, program, best);
            }
        }
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            visit_expr(cond, offset, program, best);
            visit_block(then_block, offset, program, best);
            if let Some(else_branch) = else_branch {
                visit_expr(else_branch, offset, program, best);
            }
        }
        TypedExprKind::Match { scrutinee, arms } => {
            visit_expr(scrutinee, offset, program, best);
            for arm in arms {
                visit_arm(arm, offset, program, best);
            }
        }
        TypedExprKind::Catch { body, handler, .. } => {
            visit_block(body, offset, program, best);
            visit_block(handler, offset, program, best);
        }
        TypedExprKind::HandleEffect { handler, body, .. } => {
            visit_expr(handler, offset, program, best);
            visit_block(body, offset, program, best);
        }
        TypedExprKind::Block(block)
        | TypedExprKind::Scope { block }
        | TypedExprKind::Process { block } => visit_block(block, offset, program, best),
        TypedExprKind::Return(value) => {
            if let Some(value) = value {
                visit_expr(value, offset, program, best);
            }
        }
        TypedExprKind::Unit
        | TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Char(_)
        | TypedExprKind::Str(_)
        | TypedExprKind::Local(_)
        | TypedExprKind::Function(_)
        | TypedExprKind::GenericFunction { .. }
        | TypedExprKind::Break
        | TypedExprKind::Continue
        | TypedExprKind::Error => {}
    }
}

fn visit_arm(
    arm: &TypedArm,
    offset: usize,
    program: &TypedProgram,
    best: &mut Option<(usize, SignatureHelp)>,
) {
    if let Some(guard) = &arm.guard {
        visit_expr(guard, offset, program, best);
    }
    visit_expr(&arm.body, offset, program, best);
}

fn call_help(expr: &TypedExpr, offset: usize, program: &TypedProgram) -> Option<SignatureHelp> {
    match &expr.kind {
        TypedExprKind::Call { function, args, .. } => {
            let (label, parameters) = if let Some(function) = program.functions.get(function) {
                (
                    typed_function_label(function),
                    function
                        .params
                        .iter()
                        .map(|param| format!("{}: {}", param.name, param.ty.display()))
                        .collect::<Vec<_>>(),
                )
            } else if let Some(function) = program.methods.get(function) {
                (
                    typed_function_label_skip(function, 1),
                    function
                        .params
                        .iter()
                        .skip(1)
                        .map(|param| format!("{}: {}", param.name, param.ty.display()))
                        .collect::<Vec<_>>(),
                )
            } else if let Some(signature) = program
                .externals
                .get(function)
                .or_else(|| program.external_methods.get(function))
            {
                let skip = usize::from(function.contains("::"));
                (
                    fn_sig_label(signature, skip),
                    signature
                        .params
                        .iter()
                        .skip(skip)
                        .enumerate()
                        .map(|(index, ty)| format!("arg{}: {}", index + skip, ty.display()))
                        .collect::<Vec<_>>(),
                )
            } else {
                return None;
            };
            Some(SignatureHelp {
                label,
                active_parameter: active_parameter(args, offset, parameters.len()),
                parameters,
            })
        }
        TypedExprKind::DynamicCall {
            trait_name,
            method,
            args,
            ..
        } => {
            let signature = program.trait_methods.get(trait_name)?.get(method)?;
            Some(SignatureHelp {
                label: fn_sig_label(signature, 1),
                parameters: signature
                    .params
                    .iter()
                    .skip(1)
                    .enumerate()
                    .map(|(index, ty)| format!("arg{}: {}", index + 1, ty.display()))
                    .collect(),
                active_parameter: active_parameter(args, offset, signature.params.len() - 1),
            })
        }
        TypedExprKind::EffectCall {
            effect,
            method,
            args,
        } => {
            let signature = program.effect_methods.get(effect)?.get(method)?;
            Some(SignatureHelp {
                label: fn_sig_label(signature, 0),
                parameters: signature
                    .params
                    .iter()
                    .enumerate()
                    .map(|(index, ty)| format!("arg{index}: {}", ty.display()))
                    .collect(),
                active_parameter: active_parameter(args, offset, signature.params.len()),
            })
        }
        TypedExprKind::Builtin { name, args } => {
            let signature = builtin_signature(name)?;
            Some(SignatureHelp {
                label: signature.0,
                parameters: signature.1,
                active_parameter: active_parameter(args, offset, signature.2),
            })
        }
        _ => None,
    }
}

fn active_parameter(args: &[TypedExpr], offset: usize, parameter_count: usize) -> usize {
    let active = args
        .iter()
        .position(|arg| arg.span.start <= offset && offset <= arg.span.end)
        .unwrap_or_else(|| args.iter().filter(|arg| arg.span.end < offset).count());
    active.min(parameter_count.saturating_sub(1))
}

fn builtin_signature(name: &str) -> Option<(String, Vec<String>, usize)> {
    let (params, ret): (&[&str], &str) = match name {
        "print_i32" | "println_i32" => (&["i32"], "()"),
        "print_i64" | "println_i64" => (&["i64"], "()"),
        "print_bool" | "println_bool" => (&["bool"], "()"),
        "print_f64" | "println_f64" => (&["f64"], "()"),
        "print_str" | "println_str" => (&["String"], "()"),
        "assert" => (&["bool"], "()"),
        "assert_eq_i32" => (&["i32", "i32"], "()"),
        "panic" => (&["String"], "!"),
        "exit" => (&["i32"], "!"),
        "yield_now" => (&[], "()"),
        "executor_workers" | "executor_pending" | "executor_dropped" | "executor_shutdown" => {
            (&[], "i32")
        }
        _ => return None,
    };
    let parameters = params
        .iter()
        .enumerate()
        .map(|(index, ty)| format!("arg{index}: {ty}"))
        .collect::<Vec<_>>();
    let label = format!("fn {name}({}) -> {ret}", parameters.join(", "));
    Some((label, parameters, params.len()))
}

#[allow(dead_code)]
fn span_contains(span: Span, offset: usize) -> bool {
    span.start <= offset && offset <= span.end
}
