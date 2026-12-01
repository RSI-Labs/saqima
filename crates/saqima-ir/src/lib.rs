//! Versioned, canonical Saqima IR.
//!
//! The IR is a deterministic projection of the typed program. It is intended
//! to be the optimization boundary and the persisted query value between the
//! checker and the backend:
//!
//! * all maps are `BTreeMap`/`BTreeSet`, so iteration order is canonical;
//! * the pretty-printed body is fully parenthesized and uses stable local IDs;
//! * the version is part of the serialized value and of the hash.
//!
//! v0 keeps the IR in canonical JSON with a textual form for debugging and
//! golden tests. A compact binary encoding can replace the JSON representation
//! without changing the versioned identity.

pub mod nodes;

pub use nodes::{
    IrArm, IrBlock, IrExpr, IrExprKind, IrFunction, IrParam, IrPattern, IrProgram, IrStmt,
};

use std::collections::{BTreeMap, BTreeSet};

use saqima_common::{hash_bytes, ContentHash, Hash, CANONICAL_IR_VERSION};
use saqima_typeck::{
    EnumInfo, FnSig, StructInfo, Ty, TypedArm, TypedBlock, TypedExpr, TypedExprKind, TypedFunction,
    TypedPattern, TypedProgram, TypedStmt,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalField {
    pub name: String,
    pub ty: String,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalStruct {
    pub generics: Vec<String>,
    pub bounds: BTreeMap<String, Vec<String>>,
    pub fields: Vec<CanonicalField>,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalVariant {
    pub name: String,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalEnum {
    pub generics: Vec<String>,
    pub bounds: BTreeMap<String, Vec<String>>,
    pub variants: Vec<CanonicalVariant>,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalParam {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalLocal {
    pub id: u32,
    pub name: String,
    pub ty: String,
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalFunction {
    pub module: String,
    pub name: String,
    pub params: Vec<CanonicalParam>,
    pub ret: String,
    pub effects: Vec<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_async: bool,
    pub is_public: bool,
    pub locals: Vec<CanonicalLocal>,
    /// Canonical, fully-parenthesized body text.
    pub body: String,
}

impl CanonicalFunction {
    pub fn canonical_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("canonical function must serialize")
    }

    pub fn hash(&self) -> ContentHash {
        ContentHash::new(hash_bytes(&self.canonical_bytes()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalSignature {
    pub module: String,
    pub name: String,
    pub params: Vec<String>,
    pub ret: String,
    pub effects: Vec<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_async: bool,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalModule {
    pub ir_version: u32,
    pub module: String,
    pub structs: BTreeMap<String, CanonicalStruct>,
    pub enums: BTreeMap<String, CanonicalEnum>,
    /// Function bodies, including `Type::method` keys.
    pub functions: BTreeMap<String, CanonicalFunction>,
    /// External signatures visible to this module.
    pub externals: BTreeMap<String, CanonicalSignature>,
    pub traits: BTreeSet<String>,
    pub effects: BTreeSet<String>,
    /// Structured canonical program consumed by the LLVM backend. Spans are
    /// omitted so formatting changes cannot alter the IR.
    pub program: IrProgram,
}

impl CanonicalModule {
    pub fn from_typed(program: &TypedProgram) -> Self {
        let structs = program
            .structs
            .iter()
            .map(|(name, info)| (name.clone(), canonical_struct(info)))
            .collect();
        let enums = program
            .enums
            .iter()
            .map(|(name, info)| (name.clone(), canonical_enum(info)))
            .collect();
        let mut functions = BTreeMap::new();
        for function in program.functions.values() {
            functions.insert(function.name.clone(), canonical_function(function));
        }
        for function in program.methods.values() {
            functions.insert(function.name.clone(), canonical_function(function));
        }
        let externals = program
            .externals
            .iter()
            .map(|(name, signature)| (name.clone(), canonical_signature(signature)))
            .collect();
        Self {
            ir_version: CANONICAL_IR_VERSION,
            module: program.module.clone(),
            structs,
            enums,
            functions,
            externals,
            traits: program.traits.clone(),
            effects: program.effects.clone(),
            program: IrProgram::from(program),
        }
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(value: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(value)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    pub fn from_bytes(value: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(value)
    }

    pub fn canonical_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("canonical IR must serialize")
    }

    pub fn hash(&self) -> Hash {
        hash_bytes(&self.canonical_bytes())
    }

    pub fn content_hash(&self) -> ContentHash {
        ContentHash::new(self.hash())
    }

    /// Per-function identity. Unchanged functions keep the same hash when
    /// other functions or non-body metadata change, which is the basis for
    /// function-granular incremental reuse.
    pub fn function_hashes(&self) -> BTreeMap<String, ContentHash> {
        self.functions
            .iter()
            .map(|(name, function)| (name.clone(), function.hash()))
            .collect()
    }

    /// Deterministic textual IR used by `saq ir`, golden tests and debugging.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "saqima-ir v{}\nmodule {}\n\n",
            self.ir_version, self.module
        ));
        for trait_name in &self.traits {
            out.push_str(&format!("trait {trait_name};\n"));
        }
        for effect in &self.effects {
            out.push_str(&format!("effect {effect};\n"));
        }
        if !self.traits.is_empty() || !self.effects.is_empty() {
            out.push('\n');
        }
        for (name, info) in &self.structs {
            out.push_str(&format!(
                "struct {}{} {{\n",
                name,
                format_generics(&info.generics)
            ));
            for field in &info.fields {
                out.push_str(&format!("  {}: {},\n", field.name, field.ty));
            }
            out.push_str("}\n\n");
        }
        for (name, info) in &self.enums {
            out.push_str(&format!(
                "enum {}{} {{\n",
                name,
                format_generics(&info.generics)
            ));
            for variant in &info.variants {
                out.push_str(&format!(
                    "  {}({}),\n",
                    variant.name,
                    variant.fields.join(", ")
                ));
            }
            out.push_str("}\n\n");
        }
        for function in self.functions.values() {
            out.push_str(&function_text(function));
            out.push('\n');
        }
        for signature in self.externals.values() {
            out.push_str(&format!(
                "declare {}{}({}) -> {}{}\n",
                signature.name,
                format_generics(&signature.generic_params),
                signature
                    .params
                    .iter()
                    .map(|ty| ty.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                signature.ret,
                format_effects(&signature.effects)
            ));
        }
        out
    }
}

fn canonical_struct(info: &StructInfo) -> CanonicalStruct {
    CanonicalStruct {
        generics: info.generic_params.clone(),
        bounds: info.generic_bounds.clone(),
        fields: info
            .fields
            .iter()
            .map(|field| CanonicalField {
                name: field.name.clone(),
                ty: field.ty.display(),
                index: field.index,
            })
            .collect(),
        is_public: info.is_public,
    }
}

fn canonical_enum(info: &EnumInfo) -> CanonicalEnum {
    CanonicalEnum {
        generics: info.generic_params.clone(),
        bounds: info.generic_bounds.clone(),
        variants: info
            .variants
            .iter()
            .map(|variant| CanonicalVariant {
                name: variant.name.clone(),
                fields: variant.fields.iter().map(Ty::display).collect(),
            })
            .collect(),
        is_public: info.is_public,
    }
}

fn canonical_function(function: &TypedFunction) -> CanonicalFunction {
    CanonicalFunction {
        module: function.module.clone(),
        name: function.name.clone(),
        params: function
            .params
            .iter()
            .map(|param| CanonicalParam {
                name: param.name.clone(),
                ty: param.ty.display(),
            })
            .collect(),
        ret: function.ret.display(),
        effects: function.effects.iter().cloned().collect(),
        generic_params: function.generic_params.clone(),
        generic_bounds: function.generic_bounds.clone(),
        is_async: function.is_async,
        is_public: function.is_public,
        locals: function
            .locals
            .iter()
            .map(|local| CanonicalLocal {
                id: local.id.0,
                name: local.name.clone(),
                ty: local.ty.display(),
                mutable: local.mutable,
            })
            .collect(),
        body: block_text(&function.body),
    }
}

fn canonical_signature(signature: &FnSig) -> CanonicalSignature {
    CanonicalSignature {
        module: signature.module.clone(),
        name: signature.name.clone(),
        params: signature.params.iter().map(Ty::display).collect(),
        ret: signature.ret.display(),
        effects: signature.effects.iter().cloned().collect(),
        generic_params: signature.generic_params.clone(),
        generic_bounds: signature.generic_bounds.clone(),
        is_async: signature.is_async,
        is_public: signature.is_public,
    }
}

fn function_text(function: &CanonicalFunction) -> String {
    let mut out = String::new();
    if function.is_public {
        out.push_str("pub ");
    }
    if function.is_async {
        out.push_str("async ");
    }
    out.push_str(&format!(
        "fn {}{}({}) -> {}{} {{\n",
        function.name,
        format_generics(&function.generic_params),
        function
            .params
            .iter()
            .map(|param| format!("{}: {}", param.name, param.ty))
            .collect::<Vec<_>>()
            .join(", "),
        function.ret,
        format_effects(&function.effects)
    ));
    for line in function.body.lines() {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("}\n");
    out
}

fn format_generics(generics: &[String]) -> String {
    if generics.is_empty() {
        String::new()
    } else {
        format!("<{}>", generics.join(", "))
    }
}

fn format_effects(effects: &[String]) -> String {
    if effects.is_empty() {
        String::new()
    } else {
        format!(" !{{{}}}", effects.join(", "))
    }
}

fn block_text(block: &TypedBlock) -> String {
    let mut lines = Vec::new();
    for stmt in &block.stmts {
        stmt_text(stmt, &mut lines);
    }
    if let Some(tail) = &block.tail {
        lines.push(expr_text(tail));
    }
    lines.join("\n")
}

fn stmt_text(stmt: &TypedStmt, lines: &mut Vec<String>) {
    match stmt {
        TypedStmt::Let { local, init, .. } => {
            let value = init
                .as_ref()
                .map(expr_text)
                .unwrap_or_else(|| "undef".to_string());
            lines.push(format!("let %v{} = {value};", local.0));
        }
        TypedStmt::Expr(expr) => lines.push(format!("{};", expr_text(expr))),
        TypedStmt::While { cond, body, .. } => {
            lines.push(format!("while {} {{", expr_text(cond)));
            for line in block_text(body).lines() {
                lines.push(format!("  {line}"));
            }
            lines.push("}".to_string());
        }
        TypedStmt::Loop { body, .. } => {
            lines.push("loop {".to_string());
            for line in block_text(body).lines() {
                lines.push(format!("  {line}"));
            }
            lines.push("}".to_string());
        }
        TypedStmt::For {
            local, iter, body, ..
        } => {
            lines.push(format!("for %v{} in {} {{", local.0, expr_text(iter)));
            for line in block_text(body).lines() {
                lines.push(format!("  {line}"));
            }
            lines.push("}".to_string());
        }
        TypedStmt::Return(value, _) => lines.push(format!(
            "return{};",
            value
                .as_ref()
                .map(|expr| format!(" {}", expr_text(expr)))
                .unwrap_or_default()
        )),
        TypedStmt::Break(_) => lines.push("break;".to_string()),
        TypedStmt::Continue(_) => lines.push("continue;".to_string()),
    }
}

fn expr_text(expr: &TypedExpr) -> String {
    match &expr.kind {
        TypedExprKind::Unit => "()".to_string(),
        TypedExprKind::Int(value) => value.to_string(),
        TypedExprKind::Float(value) => format!("{value:?}"),
        TypedExprKind::Bool(value) => value.to_string(),
        TypedExprKind::Char(value) => format!("{value:?}"),
        TypedExprKind::Str(value) => format!("{value:?}"),
        TypedExprKind::Local(id) => format!("%v{}", id.0),
        TypedExprKind::Function(name) => format!("fn {name}"),
        TypedExprKind::GenericFunction {
            module,
            name,
            type_args,
        } => format!(
            "fn {module}::{name}<{}>",
            type_args
                .iter()
                .map(Ty::display)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        TypedExprKind::Call {
            module,
            function,
            args,
            type_args,
        } => {
            let types = if type_args.is_empty() {
                String::new()
            } else {
                format!(
                    "<{}>",
                    type_args
                        .iter()
                        .map(Ty::display)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            format!(
                "{}::{}{}({})",
                module,
                function,
                types,
                args.iter().map(expr_text).collect::<Vec<_>>().join(", ")
            )
        }
        TypedExprKind::IndirectCall { callee, args } => format!(
            "({})({})",
            expr_text(callee),
            args.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        TypedExprKind::DynamicCall {
            trait_name,
            method,
            receiver,
            args,
            mutable,
        } => format!(
            "dyn {}{}::{}({}{})",
            if *mutable { "mut " } else { "" },
            trait_name,
            method,
            expr_text(receiver),
            if args.is_empty() {
                String::new()
            } else {
                format!(
                    ", {}",
                    args.iter().map(expr_text).collect::<Vec<_>>().join(", ")
                )
            }
        ),
        TypedExprKind::DynCoerce { expr, traits } => {
            format!("coerce<{}>({})", traits.join(" + "), expr_text(expr))
        }
        TypedExprKind::EffectCall {
            effect,
            method,
            args,
        } => format!(
            "{}.{}({})",
            effect,
            method,
            args.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        TypedExprKind::HandleEffect {
            effect,
            handler,
            body,
        } => format!(
            "handle {effect} with {} {{ {} }}",
            expr_text(handler),
            block_text(body)
        ),
        TypedExprKind::Catch {
            body,
            param,
            handler,
            ..
        } => format!(
            "catch {{ {} }} with %v{} {{ {} }}",
            block_text(body),
            param.0,
            block_text(handler)
        ),
        TypedExprKind::Builtin { name, args } => format!(
            "{}({})",
            name,
            args.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        TypedExprKind::Binary { op, lhs, rhs } => {
            format!("({} {} {})", expr_text(lhs), op.as_str(), expr_text(rhs))
        }
        TypedExprKind::Unary { op, expr } => {
            format!("({}{})", op.as_str(), expr_text(expr))
        }
        TypedExprKind::Assign { target, value } => {
            format!("({} = {})", expr_text(target), expr_text(value))
        }
        TypedExprKind::Field { base, field, index } => {
            format!("({}.{}#{index})", expr_text(base), field)
        }
        TypedExprKind::Index { base, index } => {
            format!("({}[{}])", expr_text(base), expr_text(index))
        }
        TypedExprKind::Array(items) => format!(
            "[{}]",
            items.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        TypedExprKind::StructInit {
            name,
            type_args,
            fields,
        } => {
            let mut fields: Vec<_> = fields
                .iter()
                .map(|(field, value)| format!("{field}: {}", expr_text(value)))
                .collect();
            fields.sort();
            format!(
                "{}{} {{ {} }}",
                name,
                if type_args.is_empty() {
                    String::new()
                } else {
                    format!(
                        "<{}>",
                        type_args
                            .iter()
                            .map(Ty::display)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                },
                fields.join(", ")
            )
        }
        TypedExprKind::EnumInit {
            enum_name,
            type_args,
            variant,
            fields,
        } => format!(
            "{}{}::{}({})",
            enum_name,
            if type_args.is_empty() {
                String::new()
            } else {
                format!(
                    "<{}>",
                    type_args
                        .iter()
                        .map(Ty::display)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            },
            variant,
            fields.iter().map(expr_text).collect::<Vec<_>>().join(", ")
        ),
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => format!(
            "if {} {{ {} }}{}",
            expr_text(cond),
            block_text(then_block),
            else_branch
                .as_ref()
                .map(|expr| format!(" else {{ {} }}", expr_text(expr)))
                .unwrap_or_default()
        ),
        TypedExprKind::Match { scrutinee, arms } => format!(
            "match {} {{ {} }}",
            expr_text(scrutinee),
            arms.iter().map(arm_text).collect::<Vec<_>>().join("; ")
        ),
        TypedExprKind::Block(block) => format!("{{ {} }}", block_text(block)),
        TypedExprKind::Scope { block } => format!("scope {{ {} }}", block_text(block)),
        TypedExprKind::Process { block } => format!("process {{ {} }}", block_text(block)),
        TypedExprKind::Cast { expr } => format!("({} as {})", expr_text(expr), expr.ty.display()),
        TypedExprKind::Await { expr } => format!("(await {})", expr_text(expr)),
        TypedExprKind::SpawnTask { call, .. } => format!("spawn({})", expr_text(call)),
        TypedExprKind::CancelTask { task } => format!("cancel({})", expr_text(task)),
        TypedExprKind::Resume { value } => format!("resume({})", expr_text(value)),
        TypedExprKind::Try { expr, .. } => format!("({}?)", expr_text(expr)),
        TypedExprKind::Return(value) => format!(
            "return{}",
            value
                .as_ref()
                .map(|expr| format!(" {}", expr_text(expr)))
                .unwrap_or_default()
        ),
        TypedExprKind::Break => "break".to_string(),
        TypedExprKind::Continue => "continue".to_string(),
        TypedExprKind::Error => "<error>".to_string(),
    }
}

fn arm_text(arm: &TypedArm) -> String {
    format!("{} => {}", pattern_text(&arm.pattern), expr_text(&arm.body))
}

fn pattern_text(pattern: &TypedPattern) -> String {
    match pattern {
        TypedPattern::Wildcard => "_".to_string(),
        TypedPattern::Int(value) => value.to_string(),
        TypedPattern::Bool(value) => value.to_string(),
        TypedPattern::Binding(id) => format!("%v{}", id.0),
        TypedPattern::EnumVariant {
            enum_name,
            variant,
            fields,
        } => format!(
            "{}::{}({})",
            enum_name,
            variant,
            fields
                .iter()
                .map(pattern_text)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        TypedPattern::Struct { name, fields } => format!(
            "{} {{ {} }}",
            name,
            fields
                .iter()
                .map(|(field, pattern)| format!("{field}: {}", pattern_text(pattern)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        TypedPattern::Or(alternatives) => alternatives
            .iter()
            .map(pattern_text)
            .collect::<Vec<_>>()
            .join(" | "),
    }
}

#[cfg(test)]
mod tests {
    use saqima_parser::parse_module;
    use saqima_typeck::check_module;

    use super::*;

    fn ir(source: &str) -> CanonicalModule {
        let parsed = parse_module(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let checked = check_module(&parsed.module.expect("module"));
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        CanonicalModule::from_typed(&checked.program.expect("program"))
    }

    #[test]
    fn is_versioned_and_deterministic() {
        let source = "module demo; struct P { x: i32 } fn main() -> i32 { 42 }";
        let first = ir(source);
        let second = ir(source);
        assert_eq!(first.ir_version, CANONICAL_IR_VERSION);
        assert_eq!(first.hash(), second.hash());
        assert_eq!(first.canonical_bytes(), second.canonical_bytes());
        assert_eq!(first.to_text(), second.to_text());
    }

    #[test]
    fn json_roundtrip_preserves_identity() {
        let module = ir("module demo; fn add(a: i32, b: i32) -> i32 { a + b }");
        let encoded = module.to_json().unwrap();
        let decoded = CanonicalModule::from_json(&encoded).unwrap();
        assert_eq!(module, decoded);
        assert_eq!(module.hash(), decoded.hash());
    }

    #[test]
    fn body_changes_change_the_ir_hash() {
        let a = ir("module demo; fn add(a: i32, b: i32) -> i32 { a + b }");
        let b = ir("module demo; fn add(a: i32, b: i32) -> i32 { a - b }");
        assert_ne!(a.hash(), b.hash());
    }

    #[test]
    fn text_is_stable_and_contains_canonical_bodies() {
        let module = ir(
            "module demo; struct P { x: i32 } fn main() -> i32 { let p = P { x: 40 }; p.x + 2 }",
        );
        let text = module.to_text();
        assert!(text.starts_with(&format!("saqima-ir v{CANONICAL_IR_VERSION}\nmodule demo\n")));
        assert!(text.contains("struct P"));
        assert!(text.contains("fn main()"));
        assert!(text.contains("%v0"));
    }

    #[test]
    fn generic_and_effect_metadata_are_canonical() {
        let module = ir(
            "module demo; effect Net { fn get() -> i32; } fn id<T>(v: T) -> T { v } fn main() -> i32 { id(1) }",
        );
        assert!(module.effects.contains("Net"));
        assert_eq!(module.functions["id"].generic_params, vec!["T"]);
        assert!(module.to_text().contains("effect"));
    }
}

#[cfg(test)]
mod function_hash_tests {
    use super::*;
    use saqima_parser::parse_module;
    use saqima_typeck::check_module;

    fn ir(source: &str) -> CanonicalModule {
        let parsed = parse_module(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let checked = check_module(&parsed.module.expect("module"));
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        CanonicalModule::from_typed(&checked.program.expect("program"))
    }

    #[test]
    fn unchanged_functions_keep_their_hash() {
        let first = ir("module demo; fn stable(a: i32) -> i32 { a + 1 } fn changed() -> i32 { 1 }");
        let second =
            ir("module demo; fn stable(a: i32) -> i32 { a + 1 } fn changed() -> i32 { 2 }");
        let first_hashes = first.function_hashes();
        let second_hashes = second.function_hashes();
        assert_eq!(first_hashes["stable"], second_hashes["stable"]);
        assert_ne!(first_hashes["changed"], second_hashes["changed"]);
        assert_ne!(first.hash(), second.hash());
    }

    #[test]
    fn function_hash_is_stable_and_content_addressed() {
        let module = ir("module demo; fn add(a: i32, b: i32) -> i32 { a + b }");
        let function = &module.functions["add"];
        let copy = function.clone();
        assert_eq!(function.hash(), copy.hash());
        assert_eq!(
            module.function_hashes()["add"].to_hex(),
            function.hash().to_hex()
        );
    }
}
