use saqima_ast::{Expr, FnDef, GenericParam, LiteralKind, Param, Path, Type, UnOp};

pub fn format_path(path: &Path) -> String {
    let mut value = path.as_string();
    let mut args = path.lifetime_args.clone();
    args.extend(path.args.iter().map(format_type));
    if !args.is_empty() {
        value.push('<');
        value.push_str(&args.join(", "));
        value.push('>');
    }
    value
}

pub fn format_type(ty: &Type) -> String {
    match ty {
        Type::Path(path) => format_path(path),
        Type::Ref {
            lifetime,
            mutable,
            inner,
            ..
        } => {
            let lifetime = lifetime
                .as_ref()
                .map(|lifetime| format!("{lifetime} "))
                .unwrap_or_default();
            if *mutable {
                format!("&{lifetime}mut {}", format_type(inner))
            } else {
                format!("&{lifetime}{}", format_type(inner))
            }
        }
        Type::Pointer { mutable, inner, .. } => {
            if *mutable {
                format!("*mut {}", format_type(inner))
            } else {
                format!("*const {}", format_type(inner))
            }
        }
        Type::Tuple(types, _) => {
            if types.is_empty() {
                "()".to_string()
            } else if types.len() == 1 {
                format!("({},)", format_type(&types[0]))
            } else {
                format!(
                    "({})",
                    types.iter().map(format_type).collect::<Vec<_>>().join(", ")
                )
            }
        }
        Type::Unit(_) => "()".to_string(),
        Type::Array { element, len, .. } => {
            let length = len
                .as_ref()
                .map(|expr| format_expr_summary(expr))
                .unwrap_or_else(|| "_".to_string());
            format!("[{}; {}]", format_type(element), length)
        }
        Type::Slice(element, _) => format!("[{}]", format_type(element)),
        Type::Fn {
            for_lifetimes,
            params,
            ret,
            ..
        } => {
            let binder = if for_lifetimes.is_empty() {
                String::new()
            } else {
                format!("for<{}> ", for_lifetimes.join(", "))
            };
            let params = params
                .iter()
                .map(format_type)
                .collect::<Vec<_>>()
                .join(", ");
            match ret {
                Some(ret) => format!("{binder}fn({params}) -> {}", format_type(ret)),
                None => format!("{binder}fn({params})"),
            }
        }
        Type::Dyn { bounds, .. } => format!(
            "dyn {}",
            bounds
                .iter()
                .map(|bound| {
                    let mut text = format_path(&bound.path);
                    if !bound.bindings.is_empty() {
                        text.push('<');
                        text.push_str(
                            &bound
                                .bindings
                                .iter()
                                .map(|binding| {
                                    let mut name = binding.name.name.clone();
                                    if !binding.args.is_empty() {
                                        name.push('<');
                                        name.push_str(
                                            &binding
                                                .args
                                                .iter()
                                                .map(format_type)
                                                .collect::<Vec<_>>()
                                                .join(", "),
                                        );
                                        name.push('>');
                                    }
                                    format!("{name} = {}", format_type(&binding.ty))
                                })
                                .collect::<Vec<_>>()
                                .join(", "),
                        );
                        text.push('>');
                    }
                    text
                })
                .collect::<Vec<_>>()
                .join(" + ")
        ),
        Type::Never(_) => "!".to_string(),
        Type::Infer(_) => "_".to_string(),
    }
}

pub fn format_generic_param(param: &GenericParam) -> String {
    let mut bounds = param.bounds.iter().map(format_path).collect::<Vec<_>>();
    bounds.extend(param.lifetime_bounds.iter().cloned());
    if bounds.is_empty() {
        param.name.name.clone()
    } else {
        format!("{}: {}", param.name.name, bounds.join(" + "))
    }
}

pub fn format_generics(generics: &[GenericParam]) -> String {
    if generics.is_empty() {
        String::new()
    } else {
        format!(
            "<{}>",
            generics
                .iter()
                .map(format_generic_param)
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

fn format_param(param: &Param) -> String {
    if param.is_self {
        match &param.ty {
            Type::Ref { mutable, .. } => {
                if *mutable {
                    "&mut self".to_string()
                } else {
                    "&self".to_string()
                }
            }
            _ => {
                if param.is_mut {
                    "mut self".to_string()
                } else {
                    "self".to_string()
                }
            }
        }
    } else {
        let prefix = if param.is_mut { "mut " } else { "" };
        format!("{prefix}{}: {}", param.name.name, format_type(&param.ty))
    }
}

pub fn format_fn_signature(function: &FnDef) -> String {
    let mut value = String::new();
    if function.is_async {
        value.push_str("async ");
    }
    if function.is_unsafe {
        value.push_str("unsafe ");
    }
    if let (Some(abi), None) = (&function.abi, &function.body) {
        value.push_str(&format!("extern \"{abi}\" "));
    }
    value.push_str("fn ");
    value.push_str(&function.name.name);
    value.push_str(&format_generics(&function.generics));
    value.push('(');
    let params = function
        .params
        .iter()
        .map(format_param)
        .collect::<Vec<_>>()
        .join(", ");
    value.push_str(&params);
    if function.variadic {
        if !params.is_empty() {
            value.push_str(", ");
        }
        value.push_str("...");
    }
    value.push(')');
    if let Some(ret) = &function.ret {
        value.push_str(" -> ");
        value.push_str(&format_type(ret));
    }
    if !function.effects.is_empty() {
        value.push_str(" !{");
        value.push_str(
            &function
                .effects
                .iter()
                .map(format_path)
                .collect::<Vec<_>>()
                .join(", "),
        );
        value.push('}');
    }
    // Keep C export contracts in the public signature so binary-only
    // interfaces retain ownership/safety metadata.
    for attribute in &function.attrs {
        match attribute.name.as_str() {
            "ownership" => {
                value.push_str(&format!(" #[ownership({})]", attribute.args.join(", ")));
            }
            "safety" => {
                let text = attribute.args.join(", ");
                if text.starts_with('"') && text.ends_with('"') {
                    value.push_str(&format!(" #[safety({text})]"));
                } else {
                    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
                    value.push_str(&format!(" #[safety(\"{text}\")]"));
                }
            }
            _ => {}
        }
    }
    value
}

pub fn format_expr_summary(expr: &Expr) -> String {
    match expr {
        Expr::Literal(literal) => match &literal.kind {
            LiteralKind::Int(value) | LiteralKind::Float(value) => value.clone(),
            LiteralKind::String(value) => format!("{value:?}"),
            LiteralKind::Char(value) => format!("{value:?}"),
            LiteralKind::Bool(value) => value.to_string(),
        },
        Expr::Path(path) => format_path(path),
        Expr::Unary { op, expr, .. } => format!("{}{}", unop(op), format_expr_summary(expr)),
        Expr::Paren(expr, _) => format!("({})", format_expr_summary(expr)),
        Expr::Binary { op, lhs, rhs, .. } => format!(
            "({} {} {})",
            format_expr_summary(lhs),
            op.as_str(),
            format_expr_summary(rhs)
        ),
        Expr::Cast { expr, ty, .. } => {
            format!("({} as {})", format_expr_summary(expr), format_type(ty))
        }
        Expr::Call { callee, args, .. } => format!(
            "{}({})",
            format_expr_summary(callee),
            args.iter()
                .map(format_expr_summary)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Expr::Field { base, field, .. } => {
            format!("{}.{}", format_expr_summary(base), field.name)
        }
        _ => "_".to_string(),
    }
}

fn unop(op: &UnOp) -> &'static str {
    op.as_str()
}
