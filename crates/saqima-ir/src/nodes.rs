//! Structured canonical IR nodes.
//!
//! These nodes are a deterministic projection of the typed HIR with all source
//! spans and diagnostic-only data removed. They are the input to the LLVM
//! backend: the backend never sees `TypedProgram`.
//!
//! The shape deliberately mirrors the executable subset (locals, blocks,
//! expressions, patterns) so that lowering can use stable local IDs. Spans are
//! omitted because they are not semantics and would make the canonical hash
//! depend on formatting and file position.

use std::collections::{BTreeMap, BTreeSet};

use saqima_ast::{BinOp, UnOp};
use saqima_typeck::{
    AssocImpl, EnumInfo, FnSig, LocalId, LocalInfo, StructInfo, Ty, TypedArm, TypedBlock,
    TypedExpr, TypedExprKind, TypedFunction, TypedPattern, TypedProgram, TypedStmt,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IrProgram {
    pub module: String,
    pub structs: BTreeMap<String, StructInfo>,
    pub enums: BTreeMap<String, EnumInfo>,
    pub functions: BTreeMap<String, IrFunction>,
    pub methods: BTreeMap<String, IrFunction>,
    pub function_order: Vec<String>,
    pub effects: BTreeSet<String>,
    pub externals: BTreeMap<String, FnSig>,
    pub external_methods: BTreeMap<String, FnSig>,
    pub external_generic_functions: BTreeMap<String, IrFunction>,
    pub external_generic_methods: BTreeMap<String, IrFunction>,
    pub external_function_bodies: BTreeMap<String, IrFunction>,
    pub external_method_bodies: BTreeMap<String, IrFunction>,
    pub ffi_functions: BTreeMap<String, FnSig>,
    pub trait_impls: BTreeSet<String>,
    pub trait_supertraits: BTreeMap<String, BTreeSet<String>>,
    pub trait_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    pub traits: BTreeSet<String>,
    pub trait_impl_modules: BTreeMap<String, String>,
    pub trait_assoc_types: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub trait_assoc_type_params: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    pub assoc_impls: BTreeMap<String, AssocImpl>,
    pub multi_shot_effects: BTreeSet<String>,
    pub effect_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    pub effect_impls: BTreeSet<String>,
    pub effect_impl_modules: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrFunction {
    pub module: String,
    pub name: String,
    pub params: Vec<IrParam>,
    pub ret: Ty,
    pub effects: BTreeSet<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_async: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_unsafe: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_ffi_export: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffi_contract: Option<saqima_typeck::FfiContract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<saqima_typeck::PluginSpec>,
    pub is_public: bool,
    pub locals: Vec<LocalInfo>,
    pub body: IrBlock,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<IrExpr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ensures: Vec<IrExpr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_result: Option<LocalId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrParam {
    pub name: String,
    pub ty: Ty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrBlock {
    pub stmts: Vec<IrStmt>,
    pub tail: Option<Box<IrExpr>>,
    pub ty: Ty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IrStmt {
    Let {
        local: LocalId,
        init: Option<IrExpr>,
    },
    Expr(IrExpr),
    While {
        cond: IrExpr,
        body: IrBlock,
    },
    Loop {
        body: IrBlock,
    },
    For {
        local: LocalId,
        iter: IrExpr,
        body: IrBlock,
    },
    Return(Option<IrExpr>),
    Break,
    Continue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrExpr {
    pub kind: IrExprKind,
    pub ty: Ty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IrExprKind {
    Unit,
    Int(i128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
    Local(LocalId),
    Function(String),
    GenericFunction {
        module: String,
        name: String,
        type_args: Vec<Ty>,
    },
    Call {
        module: String,
        function: String,
        args: Vec<IrExpr>,
        type_args: Vec<Ty>,
    },
    IndirectCall {
        callee: Box<IrExpr>,
        args: Vec<IrExpr>,
    },
    DynamicCall {
        trait_name: String,
        method: String,
        receiver: Box<IrExpr>,
        args: Vec<IrExpr>,
        mutable: bool,
    },
    DynCoerce {
        expr: Box<IrExpr>,
        traits: Vec<String>,
    },
    EffectCall {
        effect: String,
        method: String,
        args: Vec<IrExpr>,
    },
    HandleEffect {
        effect: String,
        handler: Box<IrExpr>,
        body: IrBlock,
    },
    Catch {
        body: IrBlock,
        param: LocalId,
        state: LocalId,
        result: LocalId,
        handler: IrBlock,
        #[serde(default, skip_serializing_if = "is_false")]
        resumable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_state: Option<LocalId>,
    },
    Builtin {
        name: String,
        args: Vec<IrExpr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<IrExpr>,
        rhs: Box<IrExpr>,
    },
    Unary {
        op: UnOp,
        expr: Box<IrExpr>,
    },
    Assign {
        target: Box<IrExpr>,
        value: Box<IrExpr>,
    },
    Field {
        base: Box<IrExpr>,
        field: String,
        index: usize,
    },
    Index {
        base: Box<IrExpr>,
        index: Box<IrExpr>,
    },
    Array(Vec<IrExpr>),
    StructInit {
        name: String,
        type_args: Vec<Ty>,
        fields: Vec<(String, IrExpr)>,
    },
    EnumInit {
        enum_name: String,
        type_args: Vec<Ty>,
        variant: String,
        fields: Vec<IrExpr>,
    },
    If {
        cond: Box<IrExpr>,
        then_block: IrBlock,
        else_branch: Option<Box<IrExpr>>,
    },
    Match {
        scrutinee: Box<IrExpr>,
        arms: Vec<IrArm>,
    },
    Block(IrBlock),
    Scope {
        block: IrBlock,
    },
    Process {
        block: IrBlock,
    },
    Cast {
        expr: Box<IrExpr>,
    },
    Await {
        expr: Box<IrExpr>,
    },
    SpawnTask {
        call: Box<IrExpr>,
        result_ty: Ty,
    },
    CancelTask {
        task: Box<IrExpr>,
    },
    Resume {
        value: Box<IrExpr>,
    },
    Try {
        expr: Box<IrExpr>,
        converter: Option<(String, String)>,
    },
    Return(Option<Box<IrExpr>>),
    Break,
    Continue,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IrArm {
    pub pattern: IrPattern,
    pub guard: Option<IrExpr>,
    pub body: IrExpr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IrPattern {
    Wildcard,
    Int(i128),
    Bool(bool),
    Binding(LocalId),
    EnumVariant {
        enum_name: String,
        variant: String,
        fields: Vec<IrPattern>,
    },
    Struct {
        name: String,
        fields: Vec<(String, IrPattern)>,
    },
    Or(Vec<IrPattern>),
}

impl From<&TypedProgram> for IrProgram {
    fn from(program: &TypedProgram) -> Self {
        Self {
            module: program.module.clone(),
            structs: program.structs.clone(),
            enums: program.enums.clone(),
            functions: program
                .functions
                .iter()
                .map(|(name, function)| (name.clone(), IrFunction::from(function)))
                .collect(),
            methods: program
                .methods
                .iter()
                .map(|(name, function)| (name.clone(), IrFunction::from(function)))
                .collect(),
            function_order: program.function_order.clone(),
            effects: program.effects.clone(),
            externals: program.externals.clone(),
            external_methods: program.external_methods.clone(),
            external_generic_functions: program
                .external_generic_functions
                .iter()
                .map(|(name, function)| (name.clone(), IrFunction::from(function)))
                .collect(),
            external_generic_methods: program
                .external_generic_methods
                .iter()
                .map(|(name, function)| (name.clone(), IrFunction::from(function)))
                .collect(),
            external_function_bodies: program
                .external_function_bodies
                .iter()
                .map(|(name, function)| (name.clone(), IrFunction::from(function)))
                .collect(),
            external_method_bodies: program
                .external_method_bodies
                .iter()
                .map(|(name, function)| (name.clone(), IrFunction::from(function)))
                .collect(),
            ffi_functions: program.ffi_functions.clone(),
            trait_impls: program.trait_impls.clone(),
            trait_supertraits: program.trait_supertraits.clone(),
            trait_methods: program.trait_methods.clone(),
            traits: program.traits.clone(),
            trait_impl_modules: program.trait_impl_modules.clone(),
            trait_assoc_types: program.trait_assoc_types.clone(),
            trait_assoc_type_params: program.trait_assoc_type_params.clone(),
            assoc_impls: program.assoc_impls.clone(),
            multi_shot_effects: program.multi_shot_effects.clone(),
            effect_methods: program.effect_methods.clone(),
            effect_impls: program.effect_impls.clone(),
            effect_impl_modules: program.effect_impl_modules.clone(),
        }
    }
}

impl From<&TypedFunction> for IrFunction {
    fn from(function: &TypedFunction) -> Self {
        Self {
            module: function.module.clone(),
            name: function.name.clone(),
            params: function
                .params
                .iter()
                .map(|param| IrParam {
                    name: param.name.clone(),
                    ty: param.ty.clone(),
                })
                .collect(),
            ret: function.ret.clone(),
            effects: function.effects.clone(),
            generic_params: function.generic_params.clone(),
            generic_bounds: function.generic_bounds.clone(),
            is_async: function.is_async,
            is_unsafe: function.is_unsafe,
            is_ffi_export: function.is_ffi_export,
            ffi_contract: function.ffi_contract.clone(),
            plugin: function.plugin.clone(),
            is_public: function.is_public,
            locals: function.locals.clone(),
            body: IrBlock::from(&function.body),
            requires: function.requires.iter().map(IrExpr::from).collect(),
            ensures: function.ensures.iter().map(IrExpr::from).collect(),
            contract_result: function.contract_result,
        }
    }
}

impl From<&TypedBlock> for IrBlock {
    fn from(block: &TypedBlock) -> Self {
        Self {
            stmts: block.stmts.iter().map(IrStmt::from).collect(),
            tail: block
                .tail
                .as_ref()
                .map(|expr| Box::new(IrExpr::from(expr.as_ref()))),
            ty: block.ty.clone(),
        }
    }
}

impl From<&TypedStmt> for IrStmt {
    fn from(stmt: &TypedStmt) -> Self {
        match stmt {
            TypedStmt::Let { local, init, .. } => IrStmt::Let {
                local: *local,
                init: init.as_ref().map(IrExpr::from),
            },
            TypedStmt::Expr(expr) => IrStmt::Expr(IrExpr::from(expr)),
            TypedStmt::While { cond, body, .. } => IrStmt::While {
                cond: IrExpr::from(cond),
                body: IrBlock::from(body),
            },
            TypedStmt::Loop { body, .. } => IrStmt::Loop {
                body: IrBlock::from(body),
            },
            TypedStmt::For {
                local, iter, body, ..
            } => IrStmt::For {
                local: *local,
                iter: IrExpr::from(iter),
                body: IrBlock::from(body),
            },
            TypedStmt::Return(value, _) => IrStmt::Return(value.as_ref().map(IrExpr::from)),
            TypedStmt::Break(_) => IrStmt::Break,
            TypedStmt::Continue(_) => IrStmt::Continue,
        }
    }
}

impl From<&TypedExpr> for IrExpr {
    fn from(expr: &TypedExpr) -> Self {
        Self {
            kind: IrExprKind::from(&expr.kind),
            ty: expr.ty.clone(),
        }
    }
}

impl From<&TypedExprKind> for IrExprKind {
    fn from(kind: &TypedExprKind) -> Self {
        match kind {
            TypedExprKind::Unit => IrExprKind::Unit,
            TypedExprKind::Int(value) => IrExprKind::Int(*value),
            TypedExprKind::Float(value) => IrExprKind::Float(*value),
            TypedExprKind::Bool(value) => IrExprKind::Bool(*value),
            TypedExprKind::Char(value) => IrExprKind::Char(*value),
            TypedExprKind::Str(value) => IrExprKind::Str(value.clone()),
            TypedExprKind::Local(id) => IrExprKind::Local(*id),
            TypedExprKind::Function(name) => IrExprKind::Function(name.clone()),
            TypedExprKind::GenericFunction {
                module,
                name,
                type_args,
            } => IrExprKind::GenericFunction {
                module: module.clone(),
                name: name.clone(),
                type_args: type_args.clone(),
            },
            TypedExprKind::Call {
                module,
                function,
                args,
                type_args,
            } => IrExprKind::Call {
                module: module.clone(),
                function: function.clone(),
                args: args.iter().map(IrExpr::from).collect(),
                type_args: type_args.clone(),
            },
            TypedExprKind::IndirectCall { callee, args } => IrExprKind::IndirectCall {
                callee: Box::new(IrExpr::from(callee.as_ref())),
                args: args.iter().map(IrExpr::from).collect(),
            },
            TypedExprKind::DynamicCall {
                trait_name,
                method,
                receiver,
                args,
                mutable,
            } => IrExprKind::DynamicCall {
                trait_name: trait_name.clone(),
                method: method.clone(),
                receiver: Box::new(IrExpr::from(receiver.as_ref())),
                args: args.iter().map(IrExpr::from).collect(),
                mutable: *mutable,
            },
            TypedExprKind::DynCoerce { expr, traits } => IrExprKind::DynCoerce {
                expr: Box::new(IrExpr::from(expr.as_ref())),
                traits: traits.clone(),
            },
            TypedExprKind::EffectCall {
                effect,
                method,
                args,
            } => IrExprKind::EffectCall {
                effect: effect.clone(),
                method: method.clone(),
                args: args.iter().map(IrExpr::from).collect(),
            },
            TypedExprKind::HandleEffect {
                effect,
                handler,
                body,
            } => IrExprKind::HandleEffect {
                effect: effect.clone(),
                handler: Box::new(IrExpr::from(handler.as_ref())),
                body: IrBlock::from(body),
            },
            TypedExprKind::Catch {
                body,
                param,
                state,
                result,
                handler,
                resumable,
                resume_state,
            } => IrExprKind::Catch {
                body: IrBlock::from(body),
                param: *param,
                state: *state,
                result: *result,
                handler: IrBlock::from(handler),
                resumable: *resumable,
                resume_state: *resume_state,
            },
            TypedExprKind::Builtin { name, args } => IrExprKind::Builtin {
                name: name.clone(),
                args: args.iter().map(IrExpr::from).collect(),
            },
            TypedExprKind::Binary { op, lhs, rhs } => IrExprKind::Binary {
                op: *op,
                lhs: Box::new(IrExpr::from(lhs.as_ref())),
                rhs: Box::new(IrExpr::from(rhs.as_ref())),
            },
            TypedExprKind::Unary { op, expr } => IrExprKind::Unary {
                op: *op,
                expr: Box::new(IrExpr::from(expr.as_ref())),
            },
            TypedExprKind::Assign { target, value } => IrExprKind::Assign {
                target: Box::new(IrExpr::from(target.as_ref())),
                value: Box::new(IrExpr::from(value.as_ref())),
            },
            TypedExprKind::Field { base, field, index } => IrExprKind::Field {
                base: Box::new(IrExpr::from(base.as_ref())),
                field: field.clone(),
                index: *index,
            },
            TypedExprKind::Index { base, index } => IrExprKind::Index {
                base: Box::new(IrExpr::from(base.as_ref())),
                index: Box::new(IrExpr::from(index.as_ref())),
            },
            TypedExprKind::Array(items) => {
                IrExprKind::Array(items.iter().map(IrExpr::from).collect())
            }
            TypedExprKind::StructInit {
                name,
                type_args,
                fields,
            } => IrExprKind::StructInit {
                name: name.clone(),
                type_args: type_args.clone(),
                fields: fields
                    .iter()
                    .map(|(field, value)| (field.clone(), IrExpr::from(value)))
                    .collect(),
            },
            TypedExprKind::EnumInit {
                enum_name,
                type_args,
                variant,
                fields,
            } => IrExprKind::EnumInit {
                enum_name: enum_name.clone(),
                type_args: type_args.clone(),
                variant: variant.clone(),
                fields: fields.iter().map(IrExpr::from).collect(),
            },
            TypedExprKind::If {
                cond,
                then_block,
                else_branch,
            } => IrExprKind::If {
                cond: Box::new(IrExpr::from(cond.as_ref())),
                then_block: IrBlock::from(then_block),
                else_branch: else_branch
                    .as_ref()
                    .map(|expr| Box::new(IrExpr::from(expr.as_ref()))),
            },
            TypedExprKind::Match { scrutinee, arms } => IrExprKind::Match {
                scrutinee: Box::new(IrExpr::from(scrutinee.as_ref())),
                arms: arms.iter().map(IrArm::from).collect(),
            },
            TypedExprKind::Block(block) => IrExprKind::Block(IrBlock::from(block)),
            TypedExprKind::Scope { block } => IrExprKind::Scope {
                block: IrBlock::from(block),
            },
            TypedExprKind::Process { block } => IrExprKind::Process {
                block: IrBlock::from(block),
            },
            TypedExprKind::Cast { expr } => IrExprKind::Cast {
                expr: Box::new(IrExpr::from(expr.as_ref())),
            },
            TypedExprKind::Await { expr } => IrExprKind::Await {
                expr: Box::new(IrExpr::from(expr.as_ref())),
            },
            TypedExprKind::SpawnTask { call, result_ty } => IrExprKind::SpawnTask {
                call: Box::new(IrExpr::from(call.as_ref())),
                result_ty: result_ty.clone(),
            },
            TypedExprKind::CancelTask { task } => IrExprKind::CancelTask {
                task: Box::new(IrExpr::from(task.as_ref())),
            },
            TypedExprKind::Resume { value } => IrExprKind::Resume {
                value: Box::new(IrExpr::from(value.as_ref())),
            },
            TypedExprKind::Try { expr, converter } => IrExprKind::Try {
                expr: Box::new(IrExpr::from(expr.as_ref())),
                converter: converter.clone(),
            },
            TypedExprKind::Return(value) => IrExprKind::Return(
                value
                    .as_ref()
                    .map(|expr| Box::new(IrExpr::from(expr.as_ref()))),
            ),
            TypedExprKind::Break => IrExprKind::Break,
            TypedExprKind::Continue => IrExprKind::Continue,
            TypedExprKind::Error => IrExprKind::Error,
        }
    }
}

impl From<&TypedArm> for IrArm {
    fn from(arm: &TypedArm) -> Self {
        Self {
            pattern: IrPattern::from(&arm.pattern),
            guard: arm.guard.as_ref().map(IrExpr::from),
            body: IrExpr::from(&arm.body),
        }
    }
}

impl From<&TypedPattern> for IrPattern {
    fn from(pattern: &TypedPattern) -> Self {
        match pattern {
            TypedPattern::Wildcard => IrPattern::Wildcard,
            TypedPattern::Int(value) => IrPattern::Int(*value),
            TypedPattern::Bool(value) => IrPattern::Bool(*value),
            TypedPattern::Binding(id) => IrPattern::Binding(*id),
            TypedPattern::EnumVariant {
                enum_name,
                variant,
                fields,
            } => IrPattern::EnumVariant {
                enum_name: enum_name.clone(),
                variant: variant.clone(),
                fields: fields.iter().map(IrPattern::from).collect(),
            },
            TypedPattern::Struct { name, fields } => IrPattern::Struct {
                name: name.clone(),
                fields: fields
                    .iter()
                    .map(|(field, pattern)| (field.clone(), IrPattern::from(pattern)))
                    .collect(),
            },
            TypedPattern::Or(alternatives) => {
                IrPattern::Or(alternatives.iter().map(IrPattern::from).collect())
            }
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}
