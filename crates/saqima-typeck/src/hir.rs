use std::collections::{BTreeMap, BTreeSet};

use saqima_ast::{BinOp, UnOp};
use saqima_common::Span;
use serde::{Deserialize, Serialize};

use crate::Ty;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LocalId(pub u32);

impl std::fmt::Display for LocalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "v{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalInfo {
    pub id: LocalId,
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Ty,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructInfo {
    pub name: String,
    pub fields: Vec<FieldInfo>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_public: bool,
}

impl StructInfo {
    pub fn field(&self, name: &str) -> Option<&FieldInfo> {
        self.fields.iter().find(|field| field.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantInfo {
    pub name: String,
    pub fields: Vec<Ty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumInfo {
    pub name: String,
    pub variants: Vec<VariantInfo>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_public: bool,
}

impl EnumInfo {
    pub fn variant(&self, name: &str) -> Option<&VariantInfo> {
        self.variants.iter().find(|variant| variant.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedParam {
    pub name: String,
    pub ty: Ty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedFunction {
    pub module: String,
    pub name: String,
    pub params: Vec<TypedParam>,
    pub ret: Ty,
    pub effects: BTreeSet<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_async: bool,
    pub is_public: bool,
    pub locals: Vec<LocalInfo>,
    pub body: TypedBlock,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedProgram {
    pub module: String,
    pub structs: BTreeMap<String, StructInfo>,
    pub enums: BTreeMap<String, EnumInfo>,
    pub functions: BTreeMap<String, TypedFunction>,
    pub methods: BTreeMap<String, TypedFunction>,
    pub function_order: Vec<String>,
    pub effects: BTreeSet<String>,
    /// Public functions from imported modules, used by codegen to emit
    /// declarations and by diagnostics.
    pub externals: BTreeMap<String, FnSig>,
    /// Public methods from imported modules.
    pub external_methods: BTreeMap<String, FnSig>,
    /// Typed bodies of imported generic functions. They are monomorphized into
    /// the importing module when a call site provides concrete type arguments.
    pub external_generic_functions: BTreeMap<String, TypedFunction>,
    /// Typed bodies of imported generic methods.
    pub external_generic_methods: BTreeMap<String, TypedFunction>,
    /// Complete external function bodies available to codegen. Project builds
    /// populate this with the closure of every module's functions.
    pub external_function_bodies: BTreeMap<String, TypedFunction>,
    /// Complete external method bodies available to codegen.
    pub external_method_bodies: BTreeMap<String, TypedFunction>,
    /// Local trait implementation keys (`Trait|SelfType`).
    pub trait_impls: BTreeSet<String>,
    /// Trait method signatures, keyed by trait then method.
    pub trait_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    /// Trait names visible in this module (local and imported).
    pub traits: BTreeSet<String>,
    /// Defining module for each trait implementation key.
    pub trait_impl_modules: BTreeMap<String, String>,
    /// Effect operation signatures, keyed by effect then operation.
    pub effect_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    /// Effect implementation keys (`Effect|HandlerType`).
    pub effect_impls: BTreeSet<String>,
    /// Defining module for each effect implementation key.
    pub effect_impl_modules: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Externals {
    pub structs: BTreeMap<String, StructInfo>,
    pub enums: BTreeMap<String, EnumInfo>,
    pub functions: BTreeMap<String, FnSig>,
    pub methods: BTreeMap<String, FnSig>,
    pub generic_functions: BTreeMap<String, TypedFunction>,
    pub generic_methods: BTreeMap<String, TypedFunction>,
    pub trait_impls: BTreeSet<String>,
    pub trait_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    pub traits: BTreeSet<String>,
    pub trait_impl_modules: BTreeMap<String, String>,
    pub effect_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    pub effect_impls: BTreeSet<String>,
    pub effect_impl_modules: BTreeMap<String, String>,
    pub effects: BTreeSet<String>,
}

impl Externals {
    pub fn is_empty(&self) -> bool {
        self.structs.is_empty()
            && self.enums.is_empty()
            && self.functions.is_empty()
            && self.methods.is_empty()
            && self.generic_functions.is_empty()
            && self.generic_methods.is_empty()
            && self.trait_impls.is_empty()
            && self.trait_methods.is_empty()
            && self.traits.is_empty()
            && self.trait_impl_modules.is_empty()
            && self.effect_methods.is_empty()
            && self.effect_impls.is_empty()
            && self.effect_impl_modules.is_empty()
            && self.effects.is_empty()
    }

    pub fn merge(&mut self, other: &Externals) -> Result<(), String> {
        for (name, info) in &other.structs {
            if self.structs.insert(name.clone(), info.clone()).is_some() {
                return Err(format!("duplicate imported type `{name}`"));
            }
        }
        for (name, info) in &other.enums {
            if self.enums.insert(name.clone(), info.clone()).is_some() {
                return Err(format!("duplicate imported type `{name}`"));
            }
        }
        for (name, signature) in &other.functions {
            if self
                .functions
                .insert(name.clone(), signature.clone())
                .is_some()
            {
                return Err(format!("duplicate imported function `{name}`"));
            }
        }
        for (name, signature) in &other.methods {
            if self
                .methods
                .insert(name.clone(), signature.clone())
                .is_some()
            {
                return Err(format!("duplicate imported method `{name}`"));
            }
        }
        for (name, function) in &other.generic_functions {
            if self
                .generic_functions
                .insert(name.clone(), function.clone())
                .is_some()
            {
                return Err(format!("duplicate imported generic function `{name}`"));
            }
        }
        for (name, function) in &other.generic_methods {
            if self
                .generic_methods
                .insert(name.clone(), function.clone())
                .is_some()
            {
                return Err(format!("duplicate imported generic method `{name}`"));
            }
        }
        for effect in &other.effects {
            self.effects.insert(effect.clone());
        }
        for implementation in &other.trait_impls {
            self.trait_impls.insert(implementation.clone());
        }
        for trait_name in &other.traits {
            self.traits.insert(trait_name.clone());
        }
        for (trait_name, methods) in &other.trait_methods {
            let entry = self.trait_methods.entry(trait_name.clone()).or_default();
            for (name, signature) in methods {
                entry.insert(name.clone(), signature.clone());
            }
        }
        for (key, module) in &other.trait_impl_modules {
            self.trait_impl_modules.insert(key.clone(), module.clone());
        }
        for (effect, methods) in &other.effect_methods {
            let entry = self.effect_methods.entry(effect.clone()).or_default();
            for (name, signature) in methods {
                entry.insert(name.clone(), signature.clone());
            }
        }
        for implementation in &other.effect_impls {
            self.effect_impls.insert(implementation.clone());
        }
        for (key, module) in &other.effect_impl_modules {
            self.effect_impl_modules.insert(key.clone(), module.clone());
        }
        Ok(())
    }
}

impl TypedProgram {
    pub fn is_copy(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Struct(name) => self
                .structs
                .get(name)
                .map(|info| info.fields.iter().all(|field| self.is_copy(&field.ty)))
                .unwrap_or(false),
            Ty::Generic(name, args) => self
                .structs
                .get(name)
                .map(|info| {
                    let substitution: BTreeMap<String, Ty> = info
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    info.fields.iter().all(|field| {
                        self.is_copy(&crate::checker::substitute(&field.ty, &substitution))
                    })
                })
                .unwrap_or(false),
            Ty::Enum(name) => self
                .enums
                .get(name)
                .map(|info| {
                    info.variants
                        .iter()
                        .all(|variant| variant.fields.iter().all(|ty| self.is_copy(ty)))
                })
                .unwrap_or(false),
            Ty::Array(element, _) => self.is_copy(element),
            Ty::String | Ty::Str => false,
            _ => ty.is_scalar_copy(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedBlock {
    pub stmts: Vec<TypedStmt>,
    pub tail: Option<Box<TypedExpr>>,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypedStmt {
    Let {
        local: LocalId,
        init: Option<TypedExpr>,
        span: Span,
    },
    Expr(TypedExpr),
    While {
        cond: TypedExpr,
        body: TypedBlock,
        span: Span,
    },
    Loop {
        body: TypedBlock,
        span: Span,
    },
    For {
        local: LocalId,
        iter: TypedExpr,
        body: TypedBlock,
        span: Span,
    },
    Return(Option<TypedExpr>, Span),
    Break(Span),
    Continue(Span),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedExpr {
    pub kind: TypedExprKind,
    pub ty: Ty,
    pub span: Span,
}

impl TypedExpr {
    pub fn new(kind: TypedExprKind, ty: Ty, span: Span) -> Self {
        Self { kind, ty, span }
    }

    pub fn error(span: Span) -> Self {
        Self::new(TypedExprKind::Error, Ty::Error, span)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypedExprKind {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
    Local(LocalId),
    Function(String),
    Call {
        module: String,
        function: String,
        args: Vec<TypedExpr>,
        type_args: Vec<Ty>,
    },
    DynamicCall {
        trait_name: String,
        method: String,
        receiver: Box<TypedExpr>,
        args: Vec<TypedExpr>,
        mutable: bool,
    },
    DynCoerce {
        expr: Box<TypedExpr>,
        trait_name: String,
    },
    EffectCall {
        effect: String,
        method: String,
        args: Vec<TypedExpr>,
    },
    HandleEffect {
        effect: String,
        handler: Box<TypedExpr>,
        body: TypedBlock,
    },
    Builtin {
        name: String,
        args: Vec<TypedExpr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<TypedExpr>,
        rhs: Box<TypedExpr>,
    },
    Unary {
        op: UnOp,
        expr: Box<TypedExpr>,
    },
    Assign {
        target: Box<TypedExpr>,
        value: Box<TypedExpr>,
    },
    Field {
        base: Box<TypedExpr>,
        field: String,
        index: usize,
    },
    Index {
        base: Box<TypedExpr>,
        index: Box<TypedExpr>,
    },
    Array(Vec<TypedExpr>),
    StructInit {
        name: String,
        type_args: Vec<Ty>,
        fields: Vec<(String, TypedExpr)>,
    },
    EnumInit {
        enum_name: String,
        type_args: Vec<Ty>,
        variant: String,
        fields: Vec<TypedExpr>,
    },
    If {
        cond: Box<TypedExpr>,
        then_block: TypedBlock,
        else_branch: Option<Box<TypedExpr>>,
    },
    Match {
        scrutinee: Box<TypedExpr>,
        arms: Vec<TypedArm>,
    },
    Block(TypedBlock),
    Cast {
        expr: Box<TypedExpr>,
    },
    Await {
        expr: Box<TypedExpr>,
    },
    Try {
        expr: Box<TypedExpr>,
    },
    Return(Option<Box<TypedExpr>>),
    Break,
    Continue,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedArm {
    pub pattern: TypedPattern,
    pub guard: Option<TypedExpr>,
    pub body: TypedExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypedPattern {
    Wildcard,
    Int(i64),
    Bool(bool),
    Binding(LocalId),
    EnumVariant {
        enum_name: String,
        variant: String,
        fields: Vec<TypedPattern>,
    },
    Struct {
        name: String,
        fields: Vec<(String, TypedPattern)>,
    },
}

/// A function signature as seen by callers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnSig {
    pub module: String,
    pub name: String,
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub effects: BTreeSet<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_async: bool,
    pub is_public: bool,
}
