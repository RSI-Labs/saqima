use std::collections::{BTreeMap, BTreeSet};

use saqima_ast::{BinOp, UnOp};
use saqima_common::{ContentHash, Span};
use serde::{Deserialize, Serialize};

use crate::ffi_contract::FfiContract;
use crate::plugin::PluginSpec;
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
    #[serde(default = "default_true")]
    pub public: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructLayout {
    /// Compiler default layout (currently C-compatible field order/alignment).
    #[default]
    Default,
    /// Explicit `#[repr(C)]`.
    C,
    /// Explicit `#[repr(packed)]`: no padding between fields.
    Packed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructInfo {
    pub name: String,
    #[serde(default)]
    pub module: String,
    #[serde(default)]
    pub layout: StructLayout,
    pub fields: Vec<FieldInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifetime_params: Vec<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<TypedExpr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invariant_self: Option<LocalId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_tuple: bool,
    /// A type with a consuming `self` method (for example `free(self)` or
    /// `close(self)`) owns a resource and must not be implicitly copied.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_copy: bool,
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
    /// Field names for struct variants, in declaration order. Empty for unit
    /// and tuple variants.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnumInfo {
    pub name: String,
    pub variants: Vec<VariantInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifetime_params: Vec<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_copy: bool,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedFunction {
    pub module: String,
    pub name: String,
    pub params: Vec<TypedParam>,
    pub ret: Ty,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_lifetime: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lifetime_bounds: BTreeMap<String, Vec<String>>,
    pub effects: BTreeSet<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_async: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_unsafe: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_ffi_export: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffi_contract: Option<FfiContract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSpec>,
    pub is_public: bool,
    pub locals: Vec<LocalInfo>,
    pub body: TypedBlock,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<TypedExpr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ensures: Vec<TypedExpr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_result: Option<LocalId>,
    pub span: Span,
}

/// Identity of one function body check.
///
/// `body_hash` is a hash of the function source (or AST when no source is
/// available). Dependencies are stored in the cache value and checked against
/// the current world after loading, so a changed signature only invalidates
/// bodies that recorded it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FunctionBodyKey {
    pub module: String,
    pub function: String,
    pub body_hash: ContentHash,
    pub compiler: String,
}

/// A cached typed body plus the world items it depended on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedFunctionBody {
    pub function: TypedFunction,
    /// Dependency key (`fn:module:name`, `type:Name`, `trait:Trait`, ...) to
    /// the fingerprint observed when the body was checked.
    pub dependencies: BTreeMap<String, ContentHash>,
}

/// Cache hook used by the driver's persistent query database.
///
/// Implementations must be cheap on a miss and must not panic. A returned body
/// is validated against the current signature and dependency fingerprints, so
/// a stale entry is harmless.
pub trait FunctionBodyCache {
    /// Load a body whose recorded dependencies all match `world`. A mismatch
    /// is a miss; the caller re-checks and overwrites the row.
    fn load(
        &self,
        key: &FunctionBodyKey,
        world: &BTreeMap<String, ContentHash>,
    ) -> Option<CachedFunctionBody>;
    fn store(&self, key: &FunctionBodyKey, body: &CachedFunctionBody);
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssocTemplate {
    /// Generic parameters declared by the GAT binding (`type Item<T> = T;`).
    pub params: Vec<String>,
    pub ty: Ty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssocImpl {
    pub pattern: Ty,
    pub types: BTreeMap<String, Ty>,
    /// Generic associated type bindings, keyed by associated type name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, AssocTemplate>,
}

/// One trait/effect implementation pattern, shared between modules for
/// coherence and orphan checks. Spans intentionally omitted so canonical IR
/// identity cannot depend on source positions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraitImplRecord {
    pub trait_name: String,
    pub self_ty: Ty,
    #[serde(default)]
    pub generics: Vec<String>,
    pub module: String,
    #[serde(default)]
    pub is_effect: bool,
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
    /// C ABI declarations used by this module. Calls use the `__c` module
    /// sentinel and the raw C symbol name.
    #[serde(default)]
    pub ffi_functions: BTreeMap<String, FnSig>,
    /// Local trait implementation keys (`Trait|SelfType`).
    pub trait_impls: BTreeSet<String>,
    /// Local implementation patterns for cross-module coherence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impl_records: Vec<TraitImplRecord>,
    /// Transitive supertraits per trait, including the trait itself.
    #[serde(default)]
    pub trait_supertraits: BTreeMap<String, BTreeSet<String>>,
    /// Trait method signatures, keyed by trait then method.
    pub trait_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    /// Trait names visible in this module (local and imported).
    pub traits: BTreeSet<String>,
    /// Defining module for each trait implementation key.
    pub trait_impl_modules: BTreeMap<String, String>,
    /// Associated type names declared by each trait.
    pub trait_assoc_types: BTreeMap<String, Vec<String>>,
    /// Generic parameters of each associated type (`Trait -> Assoc -> [T]`).
    #[serde(default)]
    pub trait_assoc_type_params: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// Associated type bindings per trait impl (`Trait|SelfType`).
    pub assoc_impls: BTreeMap<String, AssocImpl>,
    /// Effect implementations whose methods use `resume` (multi-shot).
    pub multi_shot_effects: BTreeSet<String>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impl_records: Vec<TraitImplRecord>,
    #[serde(default)]
    pub trait_supertraits: BTreeMap<String, BTreeSet<String>>,
    pub trait_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    pub traits: BTreeSet<String>,
    pub trait_impl_modules: BTreeMap<String, String>,
    #[serde(default)]
    pub trait_assoc_types: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub trait_assoc_type_params: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub assoc_impls: BTreeMap<String, AssocImpl>,
    #[serde(default)]
    pub multi_shot_effects: BTreeSet<String>,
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
            && self.impl_records.is_empty()
            && self.trait_supertraits.is_empty()
            && self.trait_methods.is_empty()
            && self.traits.is_empty()
            && self.trait_impl_modules.is_empty()
            && self.trait_assoc_types.is_empty()
            && self.trait_assoc_type_params.is_empty()
            && self.assoc_impls.is_empty()
            && self.multi_shot_effects.is_empty()
            && self.effect_methods.is_empty()
            && self.effect_impls.is_empty()
            && self.effect_impl_modules.is_empty()
            && self.effects.is_empty()
    }

    pub fn merge(&mut self, other: &Externals) -> Result<(), String> {
        for (name, info) in &other.structs {
            if let Some(existing) = self.structs.get(name) {
                if existing != info {
                    return Err(format!("duplicate imported type `{name}`"));
                }
            } else {
                self.structs.insert(name.clone(), info.clone());
            }
        }
        for (name, info) in &other.enums {
            if let Some(existing) = self.enums.get(name) {
                if existing != info {
                    return Err(format!("duplicate imported type `{name}`"));
                }
            } else {
                self.enums.insert(name.clone(), info.clone());
            }
        }
        for (name, signature) in &other.functions {
            if let Some(existing) = self.functions.get(name) {
                if existing != signature {
                    return Err(format!("duplicate imported function `{name}`"));
                }
            } else {
                self.functions.insert(name.clone(), signature.clone());
            }
        }
        for (name, signature) in &other.methods {
            if let Some(existing) = self.methods.get(name) {
                if existing != signature {
                    return Err(format!("duplicate imported method `{name}`"));
                }
            } else {
                self.methods.insert(name.clone(), signature.clone());
            }
        }
        for (name, function) in &other.generic_functions {
            if let Some(existing) = self.generic_functions.get(name) {
                if existing != function {
                    return Err(format!("duplicate imported generic function `{name}`"));
                }
            } else {
                self.generic_functions
                    .insert(name.clone(), function.clone());
            }
        }
        for (name, function) in &other.generic_methods {
            if let Some(existing) = self.generic_methods.get(name) {
                if existing != function {
                    return Err(format!("duplicate imported generic method `{name}`"));
                }
            } else {
                self.generic_methods.insert(name.clone(), function.clone());
            }
        }
        for effect in &other.effects {
            self.effects.insert(effect.clone());
        }
        for implementation in &other.trait_impls {
            self.trait_impls.insert(implementation.clone());
        }
        for record in &other.impl_records {
            if let Some(existing) = self.impl_records.iter().find(|existing| {
                existing.trait_name == record.trait_name
                    && existing.is_effect == record.is_effect
                    && crate::ty::impl_types_overlap(
                        &existing.self_ty,
                        &existing.generics,
                        &record.self_ty,
                        &record.generics,
                    )
                    && !crate::ty::impl_allows_specialization(
                        &existing.self_ty,
                        &existing.generics,
                        &record.self_ty,
                        &record.generics,
                    )
            }) {
                return Err(format!(
                    "conflicting implementations of `{}` for `{}` in modules `{}` and `{}`",
                    record.trait_name,
                    record.self_ty.display(),
                    existing.module,
                    record.module
                ));
            }
            self.impl_records.push(record.clone());
        }
        for (trait_name, supertraits) in &other.trait_supertraits {
            self.trait_supertraits
                .entry(trait_name.clone())
                .or_default()
                .extend(supertraits.iter().cloned());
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
        for (trait_name, names) in &other.trait_assoc_types {
            let entry = self
                .trait_assoc_types
                .entry(trait_name.clone())
                .or_default();
            for name in names {
                if !entry.contains(name) {
                    entry.push(name.clone());
                }
            }
        }
        for (trait_name, params) in &other.trait_assoc_type_params {
            let entry = self
                .trait_assoc_type_params
                .entry(trait_name.clone())
                .or_default();
            for (assoc, names) in params {
                entry.insert(assoc.clone(), names.clone());
            }
        }
        for (key, binding) in &other.assoc_impls {
            self.assoc_impls.insert(key.clone(), binding.clone());
        }
        for key in &other.multi_shot_effects {
            self.multi_shot_effects.insert(key.clone());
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
    /// Whether a type may be implicitly copied.
    ///
    /// A `Drop` implementation or a consuming `self` method makes a type an
    /// owning resource.  Such types must never be Copy: copying them would
    /// duplicate ownership and can lead to double free / use-after-free.
    fn implements_drop(&self, ty: &Ty) -> bool {
        let exact = format!("Drop|{}", ty.display());
        if self.trait_impls.contains(&exact) {
            return true;
        }
        let head = match ty {
            Ty::Struct(name) | Ty::Generic(name, _) | Ty::Enum(name) => Some(name.as_str()),
            _ => None,
        };
        head.is_some_and(|name| self.trait_impls.contains(&format!("Drop|{name}")))
    }

    pub fn is_copy(&self, ty: &Ty) -> bool {
        if self.implements_drop(ty) {
            return false;
        }
        match ty {
            Ty::Struct(name) => self
                .structs
                .get(name)
                .map(|info| {
                    !info.non_copy && info.fields.iter().all(|field| self.is_copy(&field.ty))
                })
                .unwrap_or(false),
            Ty::Generic(name, _) if name == "Vec" || name == "Queue" => false,
            Ty::Generic(name, args) => {
                if let Some(info) = self.structs.get(name) {
                    if info.non_copy {
                        return false;
                    }
                    let substitution: BTreeMap<String, Ty> = info
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    return info.fields.iter().all(|field| {
                        self.is_copy(&crate::checker::substitute(&field.ty, &substitution))
                    });
                }
                if let Some(info) = self.enums.get(name) {
                    if info.non_copy {
                        return false;
                    }
                    let substitution: BTreeMap<String, Ty> = info
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    return info.variants.iter().all(|variant| {
                        variant
                            .fields
                            .iter()
                            .all(|ty| self.is_copy(&crate::checker::substitute(ty, &substitution)))
                    });
                }
                false
            }
            Ty::Enum(name) => self
                .enums
                .get(name)
                .map(|info| {
                    !info.non_copy
                        && info
                            .variants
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
        args: Vec<TypedExpr>,
        type_args: Vec<Ty>,
    },
    IndirectCall {
        callee: Box<TypedExpr>,
        args: Vec<TypedExpr>,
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
        traits: Vec<String>,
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
    Catch {
        body: TypedBlock,
        param: LocalId,
        state: LocalId,
        result: LocalId,
        handler: TypedBlock,
        #[serde(default, skip_serializing_if = "is_false")]
        resumable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_state: Option<LocalId>,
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
    Scope {
        block: TypedBlock,
    },
    Process {
        block: TypedBlock,
    },
    Cast {
        expr: Box<TypedExpr>,
    },
    Await {
        expr: Box<TypedExpr>,
    },
    SpawnTask {
        call: Box<TypedExpr>,
        result_ty: Ty,
    },
    CancelTask {
        task: Box<TypedExpr>,
    },
    Resume {
        value: Box<TypedExpr>,
    },
    Try {
        expr: Box<TypedExpr>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        converter: Option<(String, String)>,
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
    Int(i128),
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
    Or(Vec<TypedPattern>),
}

/// A function signature as seen by callers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnSig {
    pub module: String,
    pub name: String,
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub effects: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifetime_params: Vec<String>,
    pub generic_params: Vec<String>,
    pub generic_bounds: BTreeMap<String, Vec<String>>,
    pub is_async: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_unsafe: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub variadic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffi_contract: Option<FfiContract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSpec>,
    pub is_public: bool,
}

/// Relocate every span in a reused body to the function's new source position.
///
/// Function source text is identical when the body cache hits, but an edit
/// earlier in the file can move the whole function. Diagnostics and the
/// ownership checker must still point at the current file.
pub fn shift_function_spans(function: &mut TypedFunction, new_span: Span) {
    let delta = new_span.start as isize - function.span.start as isize;
    function.span = new_span;
    shift_block(&mut function.body, delta);
    for expr in function
        .requires
        .iter_mut()
        .chain(function.ensures.iter_mut())
    {
        shift_expr(expr, delta);
    }
}

fn shift_offset(value: usize, delta: isize) -> usize {
    if delta >= 0 {
        value.saturating_add(delta as usize)
    } else {
        value.saturating_sub(delta.unsigned_abs())
    }
}

fn shift_span(span: &mut Span, delta: isize) {
    span.start = shift_offset(span.start, delta);
    span.end = shift_offset(span.end, delta);
}

fn shift_block(block: &mut TypedBlock, delta: isize) {
    shift_span(&mut block.span, delta);
    for stmt in &mut block.stmts {
        shift_stmt(stmt, delta);
    }
    if let Some(tail) = &mut block.tail {
        shift_expr(tail, delta);
    }
}

fn shift_stmt(stmt: &mut TypedStmt, delta: isize) {
    match stmt {
        TypedStmt::Let { init, span, .. } => {
            shift_span(span, delta);
            if let Some(init) = init {
                shift_expr(init, delta);
            }
        }
        TypedStmt::Expr(expr) => shift_expr(expr, delta),
        TypedStmt::While { cond, body, span } => {
            shift_span(span, delta);
            shift_expr(cond, delta);
            shift_block(body, delta);
        }
        TypedStmt::Loop { body, span } => {
            shift_span(span, delta);
            shift_block(body, delta);
        }
        TypedStmt::For {
            iter, body, span, ..
        } => {
            shift_span(span, delta);
            shift_expr(iter, delta);
            shift_block(body, delta);
        }
        TypedStmt::Return(value, span) => {
            shift_span(span, delta);
            if let Some(value) = value {
                shift_expr(value, delta);
            }
        }
        TypedStmt::Break(span) | TypedStmt::Continue(span) => shift_span(span, delta),
    }
}

fn shift_expr(expr: &mut TypedExpr, delta: isize) {
    shift_span(&mut expr.span, delta);
    match &mut expr.kind {
        TypedExprKind::Call { args, .. }
        | TypedExprKind::Builtin { args, .. }
        | TypedExprKind::EffectCall { args, .. } => {
            for arg in args {
                shift_expr(arg, delta);
            }
        }
        TypedExprKind::IndirectCall { callee, args } => {
            shift_expr(callee, delta);
            for arg in args {
                shift_expr(arg, delta);
            }
        }
        TypedExprKind::DynamicCall { receiver, args, .. } => {
            shift_expr(receiver, delta);
            for arg in args {
                shift_expr(arg, delta);
            }
        }
        TypedExprKind::DynCoerce { expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::CancelTask { task: expr }
        | TypedExprKind::Resume { value: expr }
        | TypedExprKind::Try { expr, .. }
        | TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Field { base: expr, .. } => shift_expr(expr, delta),
        TypedExprKind::Catch { body, handler, .. } => {
            shift_block(body, delta);
            shift_block(handler, delta);
        }
        TypedExprKind::HandleEffect { handler, body, .. } => {
            shift_expr(handler, delta);
            shift_block(body, delta);
        }
        TypedExprKind::Binary { lhs, rhs, .. } => {
            shift_expr(lhs, delta);
            shift_expr(rhs, delta);
        }
        TypedExprKind::Assign { target, value } => {
            shift_expr(target, delta);
            shift_expr(value, delta);
        }
        TypedExprKind::Index { base, index } => {
            shift_expr(base, delta);
            shift_expr(index, delta);
        }
        TypedExprKind::Array(items) => {
            for item in items {
                shift_expr(item, delta);
            }
        }
        TypedExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                shift_expr(value, delta);
            }
        }
        TypedExprKind::EnumInit { fields, .. } => {
            for value in fields {
                shift_expr(value, delta);
            }
        }
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            shift_expr(cond, delta);
            shift_block(then_block, delta);
            if let Some(else_branch) = else_branch {
                shift_expr(else_branch, delta);
            }
        }
        TypedExprKind::Match { scrutinee, arms } => {
            shift_expr(scrutinee, delta);
            for arm in arms {
                shift_span(&mut arm.span, delta);
                if let Some(guard) = &mut arm.guard {
                    shift_expr(guard, delta);
                }
                shift_expr(&mut arm.body, delta);
            }
        }
        TypedExprKind::SpawnTask { call, .. } => shift_expr(call, delta),
        TypedExprKind::Block(block)
        | TypedExprKind::Scope { block }
        | TypedExprKind::Process { block } => shift_block(block, delta),
        TypedExprKind::Return(value) => {
            if let Some(value) = value {
                shift_expr(value, delta);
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

fn is_false(value: &bool) -> bool {
    !*value
}
