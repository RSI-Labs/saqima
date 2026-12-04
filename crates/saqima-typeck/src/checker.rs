use std::collections::{BTreeMap, BTreeSet, HashSet};

use saqima_ast::*;
use saqima_common::{
    hash_canonical_json, hash_str, CancellationToken, ContentHash, Diagnostic, Span,
};
use serde::Serialize;

use crate::hir::*;
use crate::{DynBinding, Ty};

#[derive(Debug, Clone)]
pub struct CheckOutput {
    pub program: Option<TypedProgram>,
    pub diagnostics: Vec<Diagnostic>,
    /// Bodies loaded from the function body cache instead of being checked.
    pub reused_bodies: BTreeSet<String>,
    /// Bodies checked in this run (cache misses or invalid entries).
    pub rechecked_bodies: BTreeSet<String>,
}

impl CheckOutput {
    pub fn is_ok(&self) -> bool {
        self.program.is_some()
            && self
                .diagnostics
                .iter()
                .all(|diagnostic| !diagnostic.is_error())
    }
}

pub fn check_module(module: &Module) -> CheckOutput {
    TypeChecker::new(module.clone()).run()
}

/// Collect the public symbols of a module for importers.
///
/// This deliberately does not check function bodies: a dependent module only
/// needs signatures and layouts. Methods are not exported yet; cross-module
/// calls are limited to free functions.
pub fn collect_exports(module: &Module) -> (Externals, Vec<Diagnostic>) {
    let mut checker = TypeChecker::new(module.clone());
    checker.collect_definitions();
    checker.resolve_supertrait_closures();
    checker.collect_methods();
    checker.collect_functions();
    checker.validate_supertrait_impls();
    let structs = checker
        .structs
        .iter()
        .filter(|(_, info)| info.is_public)
        .map(|(name, info)| (name.clone(), info.clone()))
        .collect();
    let enums = checker
        .enums
        .iter()
        .filter(|(_, info)| info.is_public)
        .map(|(name, info)| (name.clone(), info.clone()))
        .collect();
    let functions = checker
        .functions
        .iter()
        .filter(|(_, signature)| signature.is_public)
        .map(|(name, signature)| (name.clone(), signature.clone()))
        .collect();
    let methods = checker
        .method_defs
        .iter()
        .filter(|(_, (_, signature))| signature.is_public)
        .map(|(name, (_, signature))| (name.clone(), signature.clone()))
        .collect();
    (
        Externals {
            structs,
            enums,
            functions,
            methods,
            generic_functions: BTreeMap::new(),
            generic_methods: BTreeMap::new(),
            trait_impls: checker.trait_impls.clone(),
            impl_records: checker
                .impl_records
                .iter()
                .filter(|record| record.module == checker.module_name)
                .cloned()
                .collect(),
            trait_supertraits: checker.trait_supertraits.clone(),
            trait_methods: checker.trait_methods.clone(),
            traits: checker.traits.clone(),
            trait_impl_modules: checker.trait_impl_modules.clone(),
            trait_assoc_types: checker.trait_assoc_types.clone(),
            trait_assoc_type_params: checker.trait_assoc_type_params.clone(),
            assoc_impls: checker.assoc_impls.clone(),
            multi_shot_effects: checker.multi_shot_effects.clone(),
            effect_methods: checker.effect_methods.clone(),
            effect_impls: checker.effect_impls.clone(),
            effect_impl_modules: checker.effect_impl_modules.clone(),
            effects: checker.effects.clone(),
        },
        checker.diagnostics,
    )
}

/// Build an export table from a checked program, including typed generic
/// function bodies that importers need for monomorphization.
pub fn exports_from_program(program: &TypedProgram) -> Externals {
    let structs = program
        .structs
        .iter()
        .filter(|(_, info)| info.is_public)
        .map(|(name, info)| (name.clone(), info.clone()))
        .collect();
    let enums = program
        .enums
        .iter()
        .filter(|(_, info)| info.is_public)
        .map(|(name, info)| (name.clone(), info.clone()))
        .collect();
    let mut functions = BTreeMap::new();
    let mut generic_functions = BTreeMap::new();
    for function in program.functions.values() {
        if !function.generic_params.is_empty() && function.is_public {
            generic_functions.insert(function.name.clone(), function.clone());
        }
        if !function.is_public || !function.generic_params.is_empty() {
            continue;
        }
        functions.insert(
            function.name.clone(),
            FnSig {
                module: program.module.clone(),
                name: function.name.clone(),
                params: function
                    .params
                    .iter()
                    .map(|param| param.ty.clone())
                    .collect(),
                ret: function.ret.clone(),
                effects: function.effects.clone(),
                lifetime_params: Vec::new(),
                generic_params: Vec::new(),
                generic_bounds: function.generic_bounds.clone(),
                is_async: function.is_async,
                is_unsafe: function.is_unsafe,
                variadic: false,
                ffi_contract: function.ffi_contract.clone(),
                plugin: function.plugin.clone(),
                is_public: true,
            },
        );
    }
    for (name, signature) in &program.ffi_functions {
        if signature.is_public {
            functions.insert(name.clone(), signature.clone());
        }
    }
    let mut methods = BTreeMap::new();
    let mut generic_methods = BTreeMap::new();
    for function in program.methods.values() {
        if !function.generic_params.is_empty() && function.is_public {
            generic_methods.insert(function.name.clone(), function.clone());
        }
        if !function.is_public {
            continue;
        }
        methods.insert(
            function.name.clone(),
            FnSig {
                module: program.module.clone(),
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
                ffi_contract: None,
                plugin: None,
                is_public: true,
            },
        );
    }
    Externals {
        structs,
        enums,
        functions,
        methods,
        generic_functions,
        generic_methods,
        trait_impls: program.trait_impls.clone(),
        impl_records: program.impl_records.clone(),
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
        effects: program.effects.clone(),
    }
}

#[derive(Debug, Clone)]
struct CurrentFn {
    ret: Ty,
    declared_effects: BTreeSet<String>,
    inferred_effects: BTreeSet<String>,
    is_public: bool,
    is_async: bool,
    generic_params: Vec<String>,
    generic_bounds: BTreeMap<String, Vec<String>>,
    saw_return: bool,
    infer_return: bool,
    inferred_return: Option<Ty>,
}

pub struct TypeChecker {
    module: Module,
    module_name: String,
    structs: BTreeMap<String, StructInfo>,
    enums: BTreeMap<String, EnumInfo>,
    functions: BTreeMap<String, FnSig>,
    fn_defs: BTreeMap<String, FnDef>,
    method_defs: BTreeMap<String, (FnDef, FnSig)>,
    consts: BTreeMap<String, TypedExpr>,
    trait_required_methods: BTreeMap<String, BTreeSet<String>>,
    impl_type: Option<Ty>,
    effects: BTreeSet<String>,
    traits: BTreeSet<String>,
    direct_supertraits: BTreeMap<String, BTreeSet<String>>,
    trait_supertraits: BTreeMap<String, BTreeSet<String>>,
    trait_impls: BTreeSet<String>,
    impl_records: Vec<TraitImplRecord>,
    local_traits: BTreeSet<String>,
    local_types: BTreeSet<String>,
    trait_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    trait_impl_modules: BTreeMap<String, String>,
    trait_assoc_types: BTreeMap<String, Vec<String>>,
    trait_assoc_type_params: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    assoc_impls: BTreeMap<String, AssocImpl>,
    multi_shot_effects: BTreeSet<String>,
    current_trait: Option<String>,
    current_bounds: BTreeMap<String, Vec<String>>,
    method_traits: BTreeMap<String, String>,
    effect_methods: BTreeMap<String, BTreeMap<String, FnSig>>,
    effect_impls: BTreeSet<String>,
    effect_impl_modules: BTreeMap<String, String>,
    handled_effects: Vec<BTreeSet<String>>,
    handle_depth: usize,
    diagnostics: Vec<Diagnostic>,
    current: Option<CurrentFn>,
    process_effect_reported: bool,
    scopes: Vec<BTreeMap<String, LocalId>>,
    locals: Vec<LocalInfo>,
    loop_depth: usize,
    externals: Externals,
    external_methods: BTreeMap<String, FnSig>,
    ffi_functions: BTreeMap<String, FnSig>,
    source: Option<String>,
    body_cache: Option<Box<dyn FunctionBodyCache>>,
    cancellation: Option<CancellationToken>,
    world: BTreeMap<String, ContentHash>,
    reused_bodies: BTreeSet<String>,
    rechecked_bodies: BTreeSet<String>,
    pending_async_fns: Vec<TypedFunction>,
    async_block_effects: BTreeMap<String, BTreeSet<String>>,
    closure_types: BTreeMap<String, ClosureInfo>,
    catch_handler_depth: usize,
    saw_panic_resume: bool,
    unsafe_depth: usize,
    checking_contract: bool,
}

#[derive(Debug, Clone)]
struct ClosureInfo {
    /// `(field name, captured type, struct field index)`.
    captures: Vec<(String, Ty, usize)>,
    params: Vec<Ty>,
    ret: Ty,
}

impl TypeChecker {
    pub fn new(module: Module) -> Self {
        Self::with_externals(module, Externals::default())
    }

    pub fn with_externals(module: Module, externals: Externals) -> Self {
        let module_name = module.name.as_dotted_string();
        let mut functions = externals.functions.clone();
        for (name, function) in &externals.generic_functions {
            if !function.is_public {
                continue;
            }
            functions.insert(
                name.clone(),
                FnSig {
                    module: function.module.clone(),
                    name: name.clone(),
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
                    ffi_contract: None,
                    plugin: None,
                    is_public: true,
                },
            );
        }
        let mut effects = externals.effects.clone();
        effects.insert("Process".to_string());
        let mut traits = externals.traits.clone();
        // `Drop` is a compiler-provided marker trait. A user impl supplies
        // `drop(&mut self)`, optionally declared `async`.
        traits.insert("Drop".to_string());
        traits.insert("Send".to_string());
        traits.insert("Sync".to_string());
        Self {
            module,
            module_name,
            structs: externals.structs.clone(),
            enums: externals.enums.clone(),
            functions,
            fn_defs: BTreeMap::new(),
            method_defs: BTreeMap::new(),
            consts: BTreeMap::new(),
            trait_required_methods: BTreeMap::new(),
            impl_type: None,
            effects,
            traits,
            direct_supertraits: BTreeMap::new(),
            trait_supertraits: externals.trait_supertraits.clone(),
            trait_impls: externals.trait_impls.clone(),
            impl_records: externals.impl_records.clone(),
            local_traits: BTreeSet::new(),
            local_types: BTreeSet::new(),
            trait_methods: externals.trait_methods.clone(),
            trait_impl_modules: externals.trait_impl_modules.clone(),
            trait_assoc_types: externals.trait_assoc_types.clone(),
            trait_assoc_type_params: externals.trait_assoc_type_params.clone(),
            assoc_impls: externals.assoc_impls.clone(),
            multi_shot_effects: externals.multi_shot_effects.clone(),
            current_trait: None,
            current_bounds: BTreeMap::new(),
            method_traits: BTreeMap::new(),
            effect_methods: externals.effect_methods.clone(),
            effect_impls: externals.effect_impls.clone(),
            effect_impl_modules: externals.effect_impl_modules.clone(),
            handled_effects: Vec::new(),
            handle_depth: 0,
            diagnostics: Vec::new(),
            current: None,
            process_effect_reported: false,
            scopes: Vec::new(),
            locals: Vec::new(),
            loop_depth: 0,
            external_methods: externals.methods.clone(),
            ffi_functions: BTreeMap::new(),
            externals,
            source: None,
            body_cache: None,
            cancellation: None,
            world: BTreeMap::new(),
            reused_bodies: BTreeSet::new(),
            rechecked_bodies: BTreeSet::new(),
            pending_async_fns: Vec::new(),
            async_block_effects: BTreeMap::new(),
            closure_types: BTreeMap::new(),
            catch_handler_depth: 0,
            saw_panic_resume: false,
            unsafe_depth: 0,
            checking_contract: false,
        }
    }

    /// Provide the source text so function body hashes are independent of
    /// absolute byte offsets.
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    /// Enable persistent body reuse.
    pub fn with_body_cache(mut self, cache: Box<dyn FunctionBodyCache>) -> Self {
        self.body_cache = Some(cache);
        self
    }

    pub fn with_cancellation(mut self, cancellation: CancellationToken) -> Self {
        self.cancellation = Some(cancellation);
        self
    }

    fn is_cancelled(&self) -> bool {
        self.cancellation
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    }

    pub fn run(mut self) -> CheckOutput {
        if self.is_cancelled() {
            return CheckOutput {
                program: None,
                diagnostics: vec![Diagnostic::error(
                    "SAQ0000",
                    "check cancelled",
                    Span::empty(0),
                )],
                reused_bodies: self.reused_bodies,
                rechecked_bodies: self.rechecked_bodies,
            };
        }
        self.collect_definitions();
        self.resolve_supertrait_closures();
        self.collect_methods();
        self.collect_functions();
        self.collect_consts();
        self.validate_supertrait_impls();
        let selective_imports: Vec<Span> = self
            .module
            .imports
            .iter()
            .filter(|import| !import.items.is_empty())
            .map(|import| import.span)
            .collect();
        for span in selective_imports {
            self.error(
                "SAQ1014",
                "selective item imports are not implemented; import the module by name",
                span,
            );
        }
        self.world = self.world_fingerprints();

        let mut typed_functions = BTreeMap::new();
        let mut function_order = Vec::new();
        let function_defs: Vec<FnDef> = self
            .module
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(function) => Some(function.clone()),
                _ => None,
            })
            .collect();

        for function in &function_defs {
            if self.is_cancelled() {
                break;
            }
            if function.body.is_none() {
                continue;
            }
            let Some(signature) = self.functions.get(&function.name.name).cloned() else {
                continue;
            };
            if let Some(typed) = self.check_or_reuse_body(function, &function.name.name, &signature)
            {
                function_order.push(typed.name.clone());
                typed_functions.insert(typed.name.clone(), typed);
            }
        }

        let mut typed_methods = BTreeMap::new();
        let method_defs = self.method_defs.clone();
        for (key, (function, signature)) in method_defs {
            if self.is_cancelled() {
                break;
            }
            if function.body.is_none() {
                continue;
            }
            if let Some(typed) = self.check_or_reuse_body(&function, &key, &signature) {
                typed_methods.insert(key, typed);
            }
        }

        for function in std::mem::take(&mut self.pending_async_fns) {
            function_order.push(function.name.clone());
            typed_functions.insert(function.name.clone(), function);
        }

        self.propagate_effect_summaries(&mut typed_functions, &mut typed_methods);

        let local_impl_records: Vec<TraitImplRecord> = self
            .impl_records
            .iter()
            .filter(|record| record.module == self.module_name)
            .cloned()
            .collect();
        let program = Some(TypedProgram {
            module: self.module_name,
            structs: self.structs,
            enums: self.enums,
            functions: typed_functions,
            methods: typed_methods,
            function_order,
            effects: self.effects,
            externals: self.externals.functions.clone(),
            external_methods: self.external_methods.clone(),
            external_generic_functions: self.externals.generic_functions.clone(),
            external_generic_methods: self.externals.generic_methods.clone(),
            external_function_bodies: BTreeMap::new(),
            external_method_bodies: BTreeMap::new(),
            ffi_functions: self.ffi_functions.clone(),
            trait_impls: self.trait_impls.clone(),
            impl_records: local_impl_records,
            trait_supertraits: self.trait_supertraits.clone(),
            trait_methods: self.trait_methods.clone(),
            traits: self.traits.clone(),
            trait_impl_modules: self.trait_impl_modules.clone(),
            trait_assoc_types: self.trait_assoc_types.clone(),
            trait_assoc_type_params: self.trait_assoc_type_params.clone(),
            assoc_impls: self.assoc_impls.clone(),
            multi_shot_effects: self.multi_shot_effects.clone(),
            effect_methods: self.effect_methods.clone(),
            effect_impls: self.effect_impls.clone(),
            effect_impl_modules: self.effect_impl_modules.clone(),
        });

        if let Some(program) = &program {
            let ownership = crate::borrow::check_ownership(program);
            self.diagnostics.extend(ownership);
        }

        let has_errors = self
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error());
        let program = if has_errors { None } else { program };

        CheckOutput {
            program,
            diagnostics: self.diagnostics,
            reused_bodies: self.reused_bodies,
            rechecked_bodies: self.rechecked_bodies,
        }
    }

    // -----------------------------------------------------------------
    // Definitions and signatures
    // -----------------------------------------------------------------

    fn collect_definitions(&mut self) {
        let items = self.module.items.clone();

        // Reserve all type and effect names so forward references resolve.
        for item in &items {
            match item {
                Item::Struct(definition) => {
                    self.local_types.insert(definition.name.name.clone());
                    let generics = generic_names(&definition.generics);
                    let info = StructInfo {
                        name: definition.name.name.clone(),
                        module: self.module_name.clone(),
                        layout: struct_layout(&definition.attrs),
                        fields: Vec::new(),
                        lifetime_params: lifetime_names(&definition.generics),
                        generic_params: generics,
                        generic_bounds: generic_bounds(&definition.generics),
                        invariants: Vec::new(),
                        invariant_self: None,
                        is_tuple: !definition.tuple_fields.is_empty(),
                        non_copy: definition
                            .attrs
                            .iter()
                            .any(|attr| attr.name == "non_copy" || attr.name == "no_copy"),
                        is_public: definition.vis == Visibility::Public,
                    };
                    if self
                        .structs
                        .insert(definition.name.name.clone(), info)
                        .is_some()
                    {
                        self.error(
                            "SAQ1002",
                            format!("duplicate struct `{}`", definition.name.name),
                            definition.name.span,
                        );
                    }
                }
                Item::Enum(definition) => {
                    self.local_types.insert(definition.name.name.clone());
                    let generics = generic_names(&definition.generics);
                    let info = EnumInfo {
                        name: definition.name.name.clone(),
                        variants: Vec::new(),
                        lifetime_params: lifetime_names(&definition.generics),
                        generic_params: generics,
                        generic_bounds: generic_bounds(&definition.generics),
                        non_copy: definition
                            .attrs
                            .iter()
                            .any(|attr| attr.name == "non_copy" || attr.name == "no_copy"),
                        is_public: definition.vis == Visibility::Public,
                    };
                    if self
                        .enums
                        .insert(definition.name.name.clone(), info)
                        .is_some()
                    {
                        self.error(
                            "SAQ1002",
                            format!("duplicate enum `{}`", definition.name.name),
                            definition.name.span,
                        );
                    }
                }
                Item::Trait(definition) => {
                    self.local_traits.insert(definition.name.name.clone());
                    self.traits.insert(definition.name.name.clone());
                    self.direct_supertraits.insert(
                        definition.name.name.clone(),
                        definition
                            .supertraits
                            .iter()
                            .map(|path| path.as_string())
                            .collect(),
                    );
                    self.trait_assoc_types.insert(
                        definition.name.name.clone(),
                        definition
                            .assoc_types
                            .iter()
                            .map(|assoc| assoc.name.name.clone())
                            .collect(),
                    );
                    self.trait_assoc_type_params.insert(
                        definition.name.name.clone(),
                        definition
                            .assoc_types
                            .iter()
                            .map(|assoc| {
                                (
                                    assoc.name.name.clone(),
                                    assoc
                                        .generics
                                        .iter()
                                        .map(|param| param.name.name.clone())
                                        .collect(),
                                )
                            })
                            .collect(),
                    );
                }
                Item::Effect(definition) => {
                    self.effects.insert(definition.name.name.clone());
                }
                _ => {}
            }
        }

        // Collect trait method signatures. `Self` is represented as a type
        // parameter so a bound call can substitute the concrete receiver.
        for item in &items {
            let Item::Trait(definition) = item else {
                continue;
            };
            let trait_generics = generic_names(&definition.generics);
            self.impl_type = Some(Ty::Param("Self".to_string()));
            self.current_trait = Some(definition.name.name.clone());
            let mut methods = BTreeMap::new();
            for method in &definition.methods {
                let mut generics = trait_generics.clone();
                generics.extend(generic_names(&method.generics));
                self.current_bounds = generic_bounds(&definition.generics);
                self.current_bounds.extend(generic_bounds(&method.generics));
                let mut params = Vec::new();
                for param in &method.params {
                    if param.is_self {
                        let ty = match &param.ty {
                            Type::Ref { mutable, .. } => Ty::Ref {
                                mutable: *mutable,
                                inner: Box::new(Ty::Param("Self".to_string())),
                            },
                            Type::Infer(_) => Ty::Param("Self".to_string()),
                            other => self.resolve_type(other, &generics),
                        };
                        params.push(ty);
                    } else {
                        params.push(self.resolve_type(&param.ty, &generics));
                    }
                }
                let ret = method
                    .ret
                    .as_ref()
                    .map(|ty| self.resolve_type(ty, &generics))
                    .unwrap_or(Ty::Unit);
                let mut effects = BTreeSet::new();
                for effect in &method.effects {
                    effects.insert(effect.as_string());
                }
                methods.insert(
                    method.name.name.clone(),
                    FnSig {
                        module: self.module_name.clone(),
                        name: format!("{}::{}", definition.name.name, method.name.name),
                        params,
                        ret,
                        effects,
                        lifetime_params: lifetime_names(&definition.generics),
                        generic_params: generics.clone(),
                        generic_bounds: generic_bounds(&definition.generics),
                        is_async: method.is_async,
                        is_unsafe: method.is_unsafe,
                        variadic: false,
                        ffi_contract: None,
                        plugin: None,
                        is_public: true,
                    },
                );
            }
            let required = definition
                .methods
                .iter()
                .filter(|method| method.body.is_none())
                .map(|method| method.name.name.clone())
                .collect();
            self.trait_required_methods
                .insert(definition.name.name.clone(), required);
            self.impl_type = None;
            self.current_trait = None;
            self.trait_methods
                .insert(definition.name.name.clone(), methods);
        }

        // Effect operation signatures. Operations are static: no receiver.
        for item in &items {
            let Item::Effect(definition) = item else {
                continue;
            };
            let mut methods = BTreeMap::new();
            for method in &definition.methods {
                if !method.generics.is_empty() {
                    self.error(
                        "SAQ1023",
                        "generic effect operations are not supported yet",
                        method.span,
                    );
                }
                let generics = generic_names(&method.generics);
                let params = method
                    .params
                    .iter()
                    .map(|param| self.resolve_type(&param.ty, &generics))
                    .collect();
                let ret = method
                    .ret
                    .as_ref()
                    .map(|ty| self.resolve_type(ty, &generics))
                    .unwrap_or(Ty::Unit);
                methods.insert(
                    method.name.name.clone(),
                    FnSig {
                        module: self.module_name.clone(),
                        name: format!("{}::{}", definition.name.name, method.name.name),
                        params,
                        ret,
                        effects: BTreeSet::new(),
                        lifetime_params: lifetime_names(&method.generics),
                        generic_params: generics,
                        generic_bounds: BTreeMap::new(),
                        is_async: method.is_async,
                        is_unsafe: method.is_unsafe,
                        variadic: false,
                        ffi_contract: None,
                        plugin: None,
                        is_public: true,
                    },
                );
            }
            self.effect_methods
                .insert(definition.name.name.clone(), methods);
        }

        // Fill struct fields and enum variants now that names exist.
        for item in &items {
            match item {
                Item::Struct(definition) => {
                    let generics = self
                        .structs
                        .get(&definition.name.name)
                        .map(|info| info.generic_params.clone())
                        .unwrap_or_default();
                    let lifetimes: BTreeSet<String> = self
                        .structs
                        .get(&definition.name.name)
                        .map(|info| info.lifetime_params.iter().cloned().collect())
                        .unwrap_or_default();
                    self.validate_lifetime_bounds(
                        &definition.generics,
                        &lifetimes,
                        definition.span,
                    );
                    let mut fields = Vec::new();
                    let mut seen = HashSet::new();
                    for (index, ty) in definition.tuple_fields.iter().enumerate() {
                        self.validate_type_lifetimes(ty, &lifetimes, definition.span);
                        self.validate_type_lifetime_arguments(ty, &lifetimes, definition.span);
                        seen.insert(index.to_string());
                        fields.push(FieldInfo {
                            name: index.to_string(),
                            ty: self.resolve_type(ty, &generics),
                            index,
                            public: true,
                        });
                    }
                    for (index, field) in definition.fields.iter().enumerate() {
                        if !seen.insert(field.name.name.clone()) {
                            self.error(
                                "SAQ1003",
                                format!("duplicate field `{}`", field.name.name),
                                field.name.span,
                            );
                            continue;
                        }
                        self.validate_type_lifetimes(&field.ty, &lifetimes, field.span);
                        self.validate_type_lifetime_arguments(&field.ty, &lifetimes, field.span);
                        let ty = self.resolve_type(&field.ty, &generics);
                        fields.push(FieldInfo {
                            name: field.name.name.clone(),
                            ty,
                            index,
                            public: field.vis == Visibility::Public,
                        });
                    }
                    if let Some(info) = self.structs.get_mut(&definition.name.name) {
                        info.fields = fields;
                    }
                    self.check_struct_invariants(definition);
                }
                Item::Enum(definition) => {
                    let generics = self
                        .enums
                        .get(&definition.name.name)
                        .map(|info| info.generic_params.clone())
                        .unwrap_or_default();
                    let lifetimes: BTreeSet<String> = self
                        .enums
                        .get(&definition.name.name)
                        .map(|info| info.lifetime_params.iter().cloned().collect())
                        .unwrap_or_default();
                    self.validate_lifetime_bounds(
                        &definition.generics,
                        &lifetimes,
                        definition.span,
                    );
                    let mut variants = Vec::new();
                    let mut seen = HashSet::new();
                    for variant in &definition.variants {
                        if !seen.insert(variant.name.name.clone()) {
                            self.error(
                                "SAQ1003",
                                format!("duplicate variant `{}`", variant.name.name),
                                variant.name.span,
                            );
                            continue;
                        }
                        let (fields, field_names) = match &variant.fields {
                            VariantFields::Unit => (Vec::new(), Vec::new()),
                            VariantFields::Tuple(types) => {
                                for ty in types {
                                    self.validate_type_lifetimes(ty, &lifetimes, variant.span);
                                    self.validate_type_lifetime_arguments(
                                        ty,
                                        &lifetimes,
                                        variant.span,
                                    );
                                }
                                (
                                    types
                                        .iter()
                                        .map(|ty| self.resolve_type(ty, &generics))
                                        .collect(),
                                    Vec::new(),
                                )
                            }
                            VariantFields::Struct(fields) => {
                                for field in fields {
                                    self.validate_type_lifetimes(&field.ty, &lifetimes, field.span);
                                }
                                (
                                    fields
                                        .iter()
                                        .map(|field| self.resolve_type(&field.ty, &generics))
                                        .collect(),
                                    fields.iter().map(|field| field.name.name.clone()).collect(),
                                )
                            }
                        };
                        variants.push(VariantInfo {
                            name: variant.name.name.clone(),
                            fields,
                            field_names,
                        });
                    }
                    if let Some(info) = self.enums.get_mut(&definition.name.name) {
                        info.variants = variants;
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_supertrait_closures(&mut self) {
        let names: Vec<String> = self.direct_supertraits.keys().cloned().collect();
        let mut state: BTreeMap<String, u8> = BTreeMap::new();
        for name in names {
            self.visit_supertrait(&name, &mut state);
        }
    }

    fn visit_supertrait(
        &mut self,
        trait_name: &str,
        state: &mut BTreeMap<String, u8>,
    ) -> BTreeSet<String> {
        if !self.direct_supertraits.contains_key(trait_name) {
            return self
                .trait_supertraits
                .get(trait_name)
                .cloned()
                .unwrap_or_else(|| BTreeSet::from([trait_name.to_string()]));
        }
        match state.get(trait_name).copied() {
            Some(2) => {
                return self
                    .trait_supertraits
                    .get(trait_name)
                    .cloned()
                    .unwrap_or_else(|| BTreeSet::from([trait_name.to_string()]));
            }
            Some(1) => {
                self.error(
                    "SAQ1030",
                    format!("supertrait cycle involving `{trait_name}`"),
                    Span::empty(0),
                );
                return BTreeSet::from([trait_name.to_string()]);
            }
            _ => {}
        }
        state.insert(trait_name.to_string(), 1);
        let direct = self
            .direct_supertraits
            .get(trait_name)
            .cloned()
            .unwrap_or_default();
        let mut closure = BTreeSet::from([trait_name.to_string()]);
        for supertrait in direct {
            if !self.traits.contains(&supertrait) {
                self.error(
                    "SAQ1019",
                    format!("trait `{trait_name}` declares unknown supertrait `{supertrait}`"),
                    Span::empty(0),
                );
                continue;
            }
            let nested = self.visit_supertrait(&supertrait, state);
            closure.extend(nested);
        }
        state.insert(trait_name.to_string(), 2);
        self.trait_supertraits
            .insert(trait_name.to_string(), closure.clone());
        closure
    }

    fn validate_supertrait_impls(&mut self) {
        let impls: Vec<(String, String)> = self
            .trait_impls
            .iter()
            .filter_map(|key| {
                key.split_once('|')
                    .map(|(trait_name, self_ty)| (trait_name.to_string(), self_ty.to_string()))
            })
            .collect();
        for (trait_name, self_ty) in impls {
            let Some(closure) = self.trait_supertraits.get(&trait_name).cloned() else {
                continue;
            };
            for supertrait in closure {
                if supertrait == trait_name {
                    continue;
                }
                if !self.trait_impl_exists(&supertrait, &self_ty) {
                    self.error(
                        "SAQ1030",
                        format!(
                            "impl of trait `{trait_name}` for `{self_ty}` requires an impl of supertrait `{supertrait}`"
                        ),
                        Span::empty(0),
                    );
                }
            }
        }
    }

    fn trait_impl_exists(&self, trait_name: &str, self_ty: &str) -> bool {
        if self
            .trait_impls
            .contains(&format!("{trait_name}|{self_ty}"))
        {
            return true;
        }
        let head = self_ty.split('<').next().unwrap_or(self_ty);
        self.trait_impls.contains(&format!("{trait_name}|{head}"))
    }

    fn expanded_traits(&self, traits: &BTreeSet<String>) -> BTreeSet<String> {
        // Imported traits provide a precomputed closure; local traits may not
        // have one yet while their method signatures are being resolved, so
        // also walk the direct supertrait edges.
        let mut expanded = BTreeSet::new();
        let mut stack: Vec<String> = traits.iter().cloned().collect();
        while let Some(trait_name) = stack.pop() {
            if !expanded.insert(trait_name.clone()) {
                continue;
            }
            if let Some(closure) = self.trait_supertraits.get(&trait_name) {
                for supertrait in closure {
                    if expanded.insert(supertrait.clone()) {
                        stack.push(supertrait.clone());
                    }
                }
            }
            if let Some(direct) = self.direct_supertraits.get(&trait_name) {
                for supertrait in direct {
                    if expanded.insert(supertrait.clone()) {
                        stack.push(supertrait.clone());
                    }
                }
            }
        }
        expanded
    }

    fn collect_functions(&mut self) {
        let items = self.module.items.clone();
        for item in &items {
            let Item::Fn(function) = item else {
                continue;
            };
            if function.params.iter().any(|param| param.is_self) {
                self.error(
                    "SAQ1014",
                    "methods must be declared inside an `impl` block",
                    function.span,
                );
                continue;
            }
            if function.body.is_none()
                && (!function.contract.requires.is_empty() || !function.contract.ensures.is_empty())
            {
                self.error(
                    "SAQ1028",
                    "contracts require a function body".to_string(),
                    function.span,
                );
            }

            let generics = generic_names(&function.generics);
            self.current_bounds = generic_bounds(&function.generics);
            let mut param_tys = Vec::new();
            for param in &function.params {
                param_tys.push(self.resolve_type(&param.ty, &generics));
            }
            let ret = function
                .ret
                .as_ref()
                .map(|ty| self.resolve_type(ty, &generics))
                .unwrap_or(Ty::Unit);
            let mut effects = BTreeSet::new();
            for effect in &function.effects {
                let name = effect.as_string();
                if !self.effects.contains(&name) {
                    self.error("SAQ1015", format!("unknown effect `{name}`"), effect.span);
                }
                effects.insert(name);
            }

            let mut signature = FnSig {
                module: self.module_name.clone(),
                name: function.name.name.clone(),
                params: param_tys,
                ret,
                effects,
                lifetime_params: lifetime_names(&function.generics),
                generic_bounds: generic_bounds(&function.generics),
                generic_params: generics,
                is_async: function.is_async,
                is_unsafe: function.is_unsafe,
                variadic: function.variadic,
                ffi_contract: None,
                plugin: None,
                is_public: function.vis == Visibility::Public,
            };
            for (name, bounds) in where_clause_bounds(&function.where_clause) {
                signature
                    .generic_bounds
                    .entry(name)
                    .or_default()
                    .extend(bounds);
            }

            if let Some(abi) = &function.abi {
                if abi != "C" {
                    self.error(
                        "SAQ1029",
                        format!("unsupported foreign ABI `{abi}`; only `C` is supported"),
                        function.name.span,
                    );
                }
                if function.is_async {
                    self.error("SAQ1029", "C ABI functions cannot be async", function.span);
                }
                if !signature.generic_params.is_empty() {
                    self.error(
                        "SAQ1029",
                        "C ABI functions cannot be generic",
                        function.span,
                    );
                }
                if !signature.effects.is_empty() {
                    self.error(
                        "SAQ1029",
                        "C ABI functions cannot declare effects",
                        function.span,
                    );
                }
                if function
                    .params
                    .iter()
                    .any(|param| param.is_self || param.is_mut)
                {
                    self.error(
                        "SAQ1029",
                        "C ABI functions cannot take self or mutable parameters",
                        function.span,
                    );
                }
                for (param, ty) in function.params.iter().zip(&signature.params) {
                    if !ffi_type_ok(ty) {
                        self.error(
                            "SAQ1029",
                            format!(
                                "type `{}` is not C ABI safe for parameter `{}`",
                                ty.display(),
                                param.name.name
                            ),
                            param.span,
                        );
                    }
                }
                if !ffi_return_ok(&signature.ret) {
                    self.error(
                        "SAQ1029",
                        format!(
                            "type `{}` is not C ABI safe as a return type",
                            signature.ret.display()
                        ),
                        function.span,
                    );
                }
                let has_callback = signature.params.iter().any(ffi_contains_callback)
                    || ffi_contains_callback(&signature.ret);
                if has_callback && !function.is_unsafe {
                    self.error(
                        "SAQ1029",
                        "C ABI functions with callback parameters or returns must be declared `unsafe`",
                        function.span,
                    );
                }
                if function.variadic {
                    if function.body.is_some() {
                        self.error(
                            "SAQ1029",
                            "C ABI variadic functions must be declarations without a body",
                            function.span,
                        );
                    }
                    if !function.is_unsafe {
                        self.error(
                            "SAQ1029",
                            "C ABI variadic functions must be declared `unsafe`",
                            function.span,
                        );
                    }
                    if function.params.is_empty() {
                        self.error(
                            "SAQ1029",
                            "C ABI variadic functions require at least one fixed parameter",
                            function.span,
                        );
                    }
                }
                if function.body.is_none() {
                    signature.module = "__c".to_string();
                    self.ffi_functions
                        .insert(function.name.name.clone(), signature.clone());
                    if self
                        .functions
                        .insert(function.name.name.clone(), signature)
                        .is_some()
                    {
                        self.error(
                            "SAQ1002",
                            format!("duplicate function `{}`", function.name.name),
                            function.name.span,
                        );
                    }
                    continue;
                }
                if function.vis != Visibility::Public {
                    self.error(
                        "SAQ1029",
                        "C ABI exported functions must be public",
                        function.span,
                    );
                }
                if function.name.name == "main" {
                    self.error(
                        "SAQ1029",
                        "the `main` function cannot be a C export",
                        function.span,
                    );
                }
            }

            let is_ffi_export = function.abi.as_deref() == Some("C") && function.body.is_some();
            match crate::ffi_contract::parse_contract(
                function,
                &signature.params,
                &signature.ret,
                is_ffi_export,
            ) {
                Ok(contract) => signature.ffi_contract = contract,
                Err(message) => self.error("SAQ1029", message, function.span),
            }
            match crate::plugin::parse_plugin_spec(function, &signature) {
                Ok(plugin) => signature.plugin = plugin,
                Err(message) => self.error("SAQ1029", message, function.span),
            }

            if function.variadic {
                self.error(
                    "SAQ1014",
                    "variadic parameters require a C ABI declaration".to_string(),
                    function.span,
                );
            }
            if self
                .functions
                .insert(function.name.name.clone(), signature)
                .is_some()
            {
                self.error(
                    "SAQ1002",
                    format!("duplicate function `{}`", function.name.name),
                    function.name.span,
                );
            }
            self.fn_defs
                .insert(function.name.name.clone(), function.clone());
        }
        self.validate_plugin_packaging();
    }

    fn collect_consts(&mut self) {
        let items = self.module.items.clone();
        for item in &items {
            let Item::Const(definition) = item else {
                continue;
            };
            let ty = self.resolve_type(&definition.ty, &[]);
            let value = self.check_expr(&definition.value, Some(&ty));
            if !compatible(&ty, &value.ty) {
                self.error(
                    "SAQ1004",
                    format!(
                        "const `{}` has type `{}`, but its initializer has type `{}`",
                        definition.name.name,
                        ty.display(),
                        value.ty.display()
                    ),
                    definition.span,
                );
            }
            if self
                .consts
                .insert(definition.name.name.clone(), value)
                .is_some()
            {
                self.error(
                    "SAQ1002",
                    format!("duplicate const `{}`", definition.name.name),
                    definition.name.span,
                );
            }
        }
    }

    fn validate_plugin_packaging(&mut self) {
        let plugins: Vec<(String, crate::PluginSpec)> = self
            .functions
            .iter()
            .filter_map(|(name, signature)| {
                signature
                    .plugin
                    .clone()
                    .map(|plugin| (name.clone(), plugin))
            })
            .collect();
        if plugins.len() > 1 {
            for (name, _) in &plugins {
                if let Some(function) = self.fn_defs.get(name) {
                    self.error(
                        "SAQ1029",
                        "only one `#[plugin]` init function is allowed per module",
                        function.span,
                    );
                }
            }
            return;
        }
        let Some((init_name, spec)) = plugins.first() else {
            return;
        };
        let Some(shutdown) = &spec.shutdown else {
            return;
        };
        let Some(shutdown_def) = self.fn_defs.get(shutdown).cloned() else {
            if let Some(function) = self.fn_defs.get(init_name) {
                self.error(
                    "SAQ1029",
                    format!("plugin shutdown export `{shutdown}` is not defined"),
                    function.span,
                );
            }
            return;
        };
        let span = shutdown_def.span;
        let signature = self.functions.get(shutdown).cloned();
        let valid = shutdown_def.abi.as_deref() == Some("C")
            && shutdown_def.body.is_some()
            && shutdown_def.vis == Visibility::Public
            && shutdown_def.params.is_empty()
            && shutdown_def.ret.is_none()
            && !shutdown_def.is_async
            && shutdown_def.generics.is_empty()
            && shutdown_def.effects.is_empty()
            && signature
                .as_ref()
                .is_some_and(|signature| signature.ret == Ty::Unit && signature.params.is_empty());
        if !valid {
            self.error(
                "SAQ1029",
                format!("plugin shutdown `{shutdown}` must be `pub extern \"C\" fn name() -> ()`"),
                span,
            );
        }
        if signature.is_some_and(|signature| signature.plugin.is_some()) {
            self.error(
                "SAQ1029",
                "the plugin shutdown export cannot also be a plugin init function",
                span,
            );
        }
    }

    fn collect_methods(&mut self) {
        let items = self.module.items.clone();
        for item in &items {
            let Item::Impl(block) = item else {
                continue;
            };
            // Both inherent impls and trait impls are collected as static
            // methods on the self type. Dynamic dispatch through `dyn Trait`
            // is a later milestone; static dispatch covers the 0.1 programs.
            let impl_generics = generic_names(&block.generics);
            let self_type = self.resolve_type(&block.self_ty, &impl_generics);
            let type_name = match &self_type {
                Ty::Struct(name) | Ty::Enum(name) | Ty::Generic(name, _) => name.clone(),
                Ty::Error => continue,
                other => {
                    self.error(
                        "SAQ1014",
                        format!(
                            "methods are only supported on structs and enums, found `{}`",
                            other.display()
                        ),
                        block.self_ty.span(),
                    );
                    continue;
                }
            };
            if !self.structs.contains_key(&type_name) && !self.enums.contains_key(&type_name) {
                self.error(
                    "SAQ1001",
                    format!("impl target `{type_name}` is not a struct or enum"),
                    block.self_ty.span(),
                );
                continue;
            }
            let mut impl_effect = None;
            let mut impl_trait = None;
            let is_trait_impl = block.trait_path.is_some();
            if let Some(trait_path) = &block.trait_path {
                let trait_name = trait_path.as_string();
                if self.effects.contains(&trait_name) {
                    impl_effect = Some(trait_name.clone());
                    self.check_impl_coherence(
                        &trait_name,
                        &self_type,
                        &impl_generics,
                        block.span,
                        true,
                    );
                    let exact = format!("{}|{}", trait_name, type_key(&self_type));
                    self.effect_impls.insert(exact.clone());
                    self.effect_impl_modules
                        .insert(exact, self.module_name.clone());
                    if let Ty::Generic(name, _) = &self_type {
                        let head = format!("{trait_name}|{name}");
                        self.effect_impls.insert(head.clone());
                        self.effect_impl_modules
                            .insert(head, self.module_name.clone());
                    }
                } else if self.traits.contains(&trait_name) {
                    impl_trait = Some(trait_name.clone());
                    self.check_impl_coherence(
                        &trait_name,
                        &self_type,
                        &impl_generics,
                        block.span,
                        false,
                    );
                    let exact = format!("{}|{}", trait_name, type_key(&self_type));
                    self.trait_impls.insert(exact.clone());
                    self.trait_impl_modules
                        .insert(exact, self.module_name.clone());
                    if let Ty::Generic(name, _) = &self_type {
                        // A generic impl also covers every concrete instantiation
                        // of its head type for the purpose of bound checking.
                        let head = format!("{trait_name}|{name}");
                        self.trait_impls.insert(head.clone());
                        self.trait_impl_modules
                            .insert(head, self.module_name.clone());
                    }
                } else {
                    self.error(
                        "SAQ1019",
                        format!("unknown trait or effect `{trait_name}`"),
                        trait_path.span,
                    );
                }
            }

            if impl_trait.as_deref() == Some("Drop") {
                self.validate_drop_impl(block);
            }

            self.impl_type = Some(self_type.clone());
            self.current_trait = impl_trait.clone();
            if let Some(trait_name) = &impl_trait {
                let declared = self
                    .trait_assoc_types
                    .get(trait_name)
                    .cloned()
                    .unwrap_or_default();
                let declared_params = self
                    .trait_assoc_type_params
                    .get(trait_name)
                    .cloned()
                    .unwrap_or_default();
                let mut bindings = BTreeMap::new();
                let mut templates = BTreeMap::new();
                for item in &block.items {
                    let Item::TypeAlias(alias) = item else {
                        continue;
                    };
                    if !declared.contains(&alias.name.name) {
                        self.error(
                            "SAQ1026",
                            format!(
                                "trait `{trait_name}` has no associated type `{}`",
                                alias.name.name
                            ),
                            alias.span,
                        );
                        continue;
                    }
                    let expected_params = declared_params
                        .get(&alias.name.name)
                        .cloned()
                        .unwrap_or_default();
                    let alias_params: Vec<String> = alias
                        .generics
                        .iter()
                        .map(|param| param.name.name.clone())
                        .collect();
                    if alias_params.len() != expected_params.len() {
                        self.error(
                            "SAQ1026",
                            format!(
                                "associated type `{}` expects {} generic parameter(s), found {}",
                                alias.name.name,
                                expected_params.len(),
                                alias_params.len()
                            ),
                            alias.span,
                        );
                        continue;
                    }
                    if alias_params != expected_params {
                        self.error(
                            "SAQ1026",
                            format!(
                                "associated type `{}` generic parameters must be named {}",
                                alias.name.name,
                                expected_params.join(", ")
                            ),
                            alias.span,
                        );
                        continue;
                    }
                    let mut scope = impl_generics.clone();
                    scope.extend(alias_params.iter().cloned());
                    let ty = self.resolve_type(&alias.ty, &scope);
                    if expected_params.is_empty() {
                        bindings.insert(alias.name.name.clone(), ty);
                    } else {
                        templates.insert(
                            alias.name.name.clone(),
                            AssocTemplate {
                                params: expected_params,
                                ty,
                            },
                        );
                    }
                }
                for name in &declared {
                    let params = declared_params
                        .get(name)
                        .map(|params| params.len())
                        .unwrap_or(0);
                    let bound = if params == 0 {
                        bindings.contains_key(name)
                    } else {
                        templates.contains_key(name)
                    };
                    if !bound {
                        self.error(
                            "SAQ1026",
                            format!(
                                "impl of trait `{trait_name}` is missing associated type `{name}`"
                            ),
                            block.span,
                        );
                    }
                }
                if !declared.is_empty() {
                    let binding = AssocImpl {
                        pattern: self_type.clone(),
                        types: bindings,
                        templates,
                    };
                    self.assoc_impls.insert(
                        format!("{trait_name}|{}", self_type.display()),
                        binding.clone(),
                    );
                    if let Ty::Generic(name, _) = &self_type {
                        self.assoc_impls
                            .insert(format!("{trait_name}|{name}"), binding);
                    }
                }
            } else {
                for item in &block.items {
                    if let Item::TypeAlias(alias) = item {
                        self.error(
                            "SAQ1026",
                            "associated types require a trait impl",
                            alias.span,
                        );
                    }
                }
            }
            for item in &block.items {
                let Item::Fn(function) = item else {
                    continue;
                };
                let key = format!("{}::{}", self_type.display(), function.name.name);
                if let Some(trait_name) = &impl_trait {
                    self.method_traits.insert(key.clone(), trait_name.clone());
                }
                if let Some(effect_name) = &impl_effect {
                    self.method_traits.insert(key.clone(), effect_name.clone());
                }
                let mut generics = impl_generics.clone();
                generics.extend(generic_names(&function.generics));
                self.current_bounds = generic_bounds(&block.generics);
                self.current_bounds
                    .extend(generic_bounds(&function.generics));
                let mut params = Vec::new();
                for param in &function.params {
                    if param.is_self {
                        let ty = match &param.ty {
                            Type::Ref { mutable, .. } => Ty::Ref {
                                mutable: *mutable,
                                inner: Box::new(self_type.clone()),
                            },
                            Type::Infer(_) => self_type.clone(),
                            other => self.resolve_type(other, &generics),
                        };
                        params.push(ty);
                    } else {
                        params.push(self.resolve_type(&param.ty, &generics));
                    }
                }
                let ret = function
                    .ret
                    .as_ref()
                    .map(|ty| self.resolve_type(ty, &generics))
                    .unwrap_or(Ty::Unit);
                let mut effects = BTreeSet::new();
                for effect in &function.effects {
                    let name = effect.as_string();
                    if !self.effects.contains(&name) {
                        self.error("SAQ1015", format!("unknown effect `{name}`"), effect.span);
                    }
                    effects.insert(name);
                }
                let mut bounds = generic_bounds(&block.generics);
                bounds.extend(generic_bounds(&function.generics));
                for (name, where_bounds) in where_clause_bounds(&function.where_clause) {
                    bounds.entry(name).or_default().extend(where_bounds);
                }
                let signature = FnSig {
                    module: self.module_name.clone(),
                    name: key.clone(),
                    params,
                    ret,
                    effects,
                    lifetime_params: {
                        let mut lifetimes = lifetime_names(&block.generics);
                        lifetimes.extend(lifetime_names(&function.generics));
                        lifetimes
                    },
                    generic_bounds: bounds,
                    generic_params: generics,
                    is_async: function.is_async,
                    is_unsafe: function.is_unsafe,
                    variadic: false,
                    ffi_contract: None,
                    plugin: None,
                    is_public: is_trait_impl || function.vis == Visibility::Public,
                };
                if let Some(trait_name) = &impl_trait {
                    if let Some(declared) = self
                        .trait_methods
                        .get(trait_name)
                        .and_then(|methods| methods.get(&function.name.name))
                        .cloned()
                    {
                        self.check_trait_impl_signature(
                            trait_name,
                            &declared,
                            &signature,
                            &self_type,
                            function.name.span,
                        );
                    }
                }
                if self
                    .method_defs
                    .insert(key.clone(), (function.clone(), signature))
                    .is_some()
                {
                    self.error(
                        "SAQ1002",
                        format!("duplicate method `{key}`"),
                        function.name.span,
                    );
                }
            }
            if let Some(trait_name) = &impl_trait {
                if let Some(required) = self.trait_required_methods.get(trait_name).cloned() {
                    for method in required {
                        let key = format!("{}::{method}", self_type.display());
                        if !self.method_defs.contains_key(&key) {
                            self.error(
                                "SAQ1039",
                                format!(
                                    "impl of trait `{trait_name}` is missing required method `{method}`"
                                ),
                                block.span,
                            );
                        }
                    }
                }
            }
            if let Some(effect_name) = &impl_effect {
                let uses_resume = block.items.iter().any(|item| {
                    matches!(item, Item::Fn(function) if function.body.as_ref().is_some_and(block_uses_resume))
                });
                if uses_resume {
                    if let Some(methods) = self.effect_methods.get(effect_name).cloned() {
                        for signature in methods.values() {
                            if !multi_shot_value_ty(&signature.ret) {
                                self.error(
                                    "SAQ1028",
                                    "multi-shot effects do not support this operation result type yet",
                                    block.span,
                                );
                            }
                            if signature.params.len() > 4 {
                                self.error(
                                    "SAQ1028",
                                    "multi-shot effects support at most four operation parameters",
                                    block.span,
                                );
                            }
                            if signature.params.iter().any(|ty| !multi_shot_value_ty(ty)) {
                                self.error(
                                    "SAQ1028",
                                    "multi-shot effects do not support this operation parameter type yet",
                                    block.span,
                                );
                            }
                        }
                    }
                    let exact = format!("{effect_name}|{}", self_type.display());
                    self.multi_shot_effects.insert(exact);
                    if let Ty::Generic(name, _) = &self_type {
                        self.multi_shot_effects
                            .insert(format!("{effect_name}|{name}"));
                    }
                }
                let operations = self
                    .effect_methods
                    .get(effect_name)
                    .cloned()
                    .unwrap_or_default();
                for (method, operation) in &operations {
                    let key = format!("{}::{method}", self_type.display());
                    let Some((_, signature)) = self.method_defs.get(&key).cloned() else {
                        self.error(
                            "SAQ1023",
                            format!("handler `{type_name}` is missing effect operation `{method}`"),
                            block.span,
                        );
                        continue;
                    };
                    let receiver_ok = matches!(signature.params.first(), Some(Ty::Ref { .. }));
                    let params_ok = signature.params.len() == operation.params.len() + 1
                        && signature
                            .params
                            .iter()
                            .skip(1)
                            .zip(&operation.params)
                            .all(|(actual, expected)| actual == expected);
                    if !signature.generic_params.is_empty() {
                        self.error(
                            "SAQ1023",
                            "generic effect handlers are not supported yet",
                            block.span,
                        );
                    }
                    if !receiver_ok || !params_ok || signature.ret != operation.ret {
                        self.error(
                            "SAQ1023",
                            format!(
                                "handler method `{key}` does not match effect operation `{effect_name}::{method}`"
                            ),
                            block.span,
                        );
                    }
                }
            }
            self.impl_type = None;
            self.current_trait = None;
        }
    }

    /// Compare an impl method against the trait declaration.
    ///
    /// Full projection/associated-type normalization belongs to a later
    /// pass; this checks the concrete shape that codegen relies on (receiver
    /// and parameter arity, async/unsafe, and types when they contain no
    /// unresolved projections).
    fn check_trait_impl_signature(
        &mut self,
        trait_name: &str,
        declared: &FnSig,
        actual: &FnSig,
        self_ty: &Ty,
        span: Span,
    ) {
        let mut substitution = BTreeMap::new();
        substitution.insert("Self".to_string(), self_ty.clone());
        let declared_params: Vec<Ty> = declared
            .params
            .iter()
            .map(|ty| substitute(ty, &substitution))
            .collect();
        if declared_params.len() != actual.params.len() {
            self.error(
                "SAQ1038",
                format!(
                    "method `{}` has {} parameter(s), but trait `{trait_name}` declares {}",
                    actual.name,
                    actual.params.len(),
                    declared_params.len()
                ),
                span,
            );
            return;
        }
        if declared.is_async != actual.is_async {
            self.error(
                "SAQ1038",
                format!(
                    "method `{}` async-ness does not match trait `{trait_name}`",
                    actual.name
                ),
                span,
            );
        }
        if declared.is_unsafe != actual.is_unsafe {
            self.error(
                "SAQ1038",
                format!(
                    "method `{}` unsafe-ness does not match trait `{trait_name}`",
                    actual.name
                ),
                span,
            );
        }
        for (index, (declared_ty, actual_ty)) in
            declared_params.iter().zip(actual.params.iter()).enumerate()
        {
            if type_contains_projection(declared_ty) || type_contains_projection(actual_ty) {
                continue;
            }
            if declared_ty != actual_ty {
                self.error(
                    "SAQ1038",
                    format!(
                        "parameter {} of method `{}` has type `{}`, but trait `{trait_name}` declares `{}`",
                        index + 1,
                        actual.name,
                        actual_ty.display(),
                        declared_ty.display()
                    ),
                    span,
                );
            }
        }
        let declared_ret = substitute(&declared.ret, &substitution);
        if !type_contains_projection(&declared_ret)
            && !type_contains_projection(&actual.ret)
            && declared_ret != actual.ret
        {
            self.error(
                "SAQ1038",
                format!(
                    "method `{}` returns `{}`, but trait `{trait_name}` declares `{}`",
                    actual.name,
                    actual.ret.display(),
                    declared_ret.display()
                ),
                span,
            );
        }
    }

    fn validate_drop_impl(&mut self, block: &ImplBlock) {
        let drop_methods = block
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(function) if function.name.name == "drop" => Some(function),
                _ => None,
            })
            .collect::<Vec<_>>();
        if drop_methods.is_empty() {
            self.error(
                "SAQ1033",
                "`Drop` impl must define `drop(&mut self)`",
                block.span,
            );
            return;
        }
        if drop_methods.len() > 1 {
            self.error(
                "SAQ1033",
                "`Drop` impl must define `drop` exactly once",
                block.span,
            );
            return;
        }
        let method = drop_methods[0];
        let receiver_ok = method.params.len() == 1
            && method.params[0].is_self
            && matches!(method.params[0].ty, Type::Ref { mutable: true, .. });
        let return_ok = matches!(method.ret, None | Some(Type::Unit(_)));
        if !receiver_ok || !return_ok || !method.generics.is_empty() {
            self.error(
                "SAQ1033",
                "`Drop::drop` must be `fn drop(&mut self)` (optionally async) and return `()`",
                method.span,
            );
        }
    }

    fn lookup_method(&self, receiver: &Ty, method: &str) -> Option<(String, FnSig)> {
        let receiver = strip_receiver(receiver);
        let head = struct_name_of(receiver)?;
        let mut best: Option<(String, FnSig, Ty, Vec<String>)> = None;
        let candidates = self
            .method_defs
            .iter()
            .map(|(key, (_, signature))| (key, signature))
            .chain(self.external_methods.iter());
        for (key, signature) in candidates {
            if !key.ends_with(&format!("::{method}")) {
                continue;
            }
            let Some(self_type) = signature.params.first() else {
                continue;
            };
            let self_type = strip_receiver(self_type);
            if struct_name_of(self_type) != Some(head.clone()) {
                continue;
            }
            if self_type == receiver {
                return Some((key.clone(), signature.clone()));
            }
            if !crate::ty::impl_covers(self_type, &signature.generic_params, receiver, &[]) {
                continue;
            }
            let candidate_generics = signature.generic_params.clone();
            let more_specific = best
                .as_ref()
                .is_none_or(|(_, _, best_type, best_generics)| {
                    crate::ty::impl_covers(best_type, best_generics, self_type, &candidate_generics)
                        && !crate::ty::impl_covers(
                            self_type,
                            &candidate_generics,
                            best_type,
                            best_generics,
                        )
                });
            if more_specific {
                best = Some((
                    key.clone(),
                    signature.clone(),
                    self_type.clone(),
                    candidate_generics,
                ));
            }
        }
        best.map(|(key, signature, _, _)| (key, signature))
    }

    fn is_send(&self, ty: &Ty) -> bool {
        self.is_send_depth(ty, 0)
    }

    fn is_send_depth(&self, ty: &Ty, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match ty {
            Ty::Unit
            | Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::I128
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::U128
            | Ty::Usize
            | Ty::Isize
            | Ty::F32
            | Ty::F64
            | Ty::Char
            | Ty::String
            | Ty::Str
            | Ty::Task(_)
            | Ty::Never
            | Ty::Error => true,
            Ty::Array(element, _) => self.is_send_depth(element, depth + 1),
            // A spawned task has no lifetime parameter tying the reference to
            // the caller's stack.  References are therefore never Send across
            // a task boundary in this version of the checker.
            Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. } => false,
            Ty::Dyn { traits, .. } => traits.iter().any(|trait_name| trait_name == "Send"),
            Ty::Param(name) => self
                .current_bounds
                .get(name)
                .is_some_and(|bounds| bounds.iter().any(|bound| bound == "Send")),
            Ty::Struct(name) => self
                .structs
                .get(name)
                .is_none_or(|info| self.fields_are_send(&info.fields, &BTreeMap::new(), depth + 1)),
            Ty::Enum(name) => self.enums.get(name).is_none_or(|info| {
                info.variants.iter().all(|variant| {
                    variant
                        .fields
                        .iter()
                        .all(|field| self.is_send_depth(field, depth + 1))
                })
            }),
            Ty::Generic(name, args) => {
                if !args.iter().all(|arg| self.is_send_depth(arg, depth + 1)) {
                    return false;
                }
                if let Some(info) = self.structs.get(name) {
                    let substitution: BTreeMap<String, Ty> = info
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    self.fields_are_send(&info.fields, &substitution, depth + 1)
                } else if let Some(info) = self.enums.get(name) {
                    let substitution: BTreeMap<String, Ty> = info
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    info.variants.iter().all(|variant| {
                        variant.fields.iter().all(|field| {
                            self.is_send_depth(&substitute(field, &substitution), depth + 1)
                        })
                    })
                } else {
                    false
                }
            }
        }
    }

    fn is_sync(&self, ty: &Ty) -> bool {
        self.is_sync_depth(ty, 0)
    }

    fn is_sync_depth(&self, ty: &Ty, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match ty {
            Ty::Unit
            | Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::I128
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::U128
            | Ty::Usize
            | Ty::Isize
            | Ty::F32
            | Ty::F64
            | Ty::Char
            | Ty::String
            | Ty::Str
            | Ty::Task(_)
            | Ty::Never
            | Ty::Error => true,
            Ty::Array(element, _) => self.is_sync_depth(element, depth + 1),
            // `&T` / `&mut T` are Sync when `T` is Sync, matching Rust's rules.
            Ty::Ref { inner, .. } => self.is_sync_depth(inner, depth + 1),
            Ty::Ptr { .. } | Ty::Fn { .. } => false,
            Ty::Dyn { traits, .. } => traits.iter().any(|trait_name| trait_name == "Sync"),
            Ty::Param(name) => self
                .current_bounds
                .get(name)
                .is_some_and(|bounds| bounds.iter().any(|bound| bound == "Sync")),
            Ty::Struct(name) => self
                .structs
                .get(name)
                .is_none_or(|info| self.fields_are_sync(&info.fields, &BTreeMap::new(), depth + 1)),
            Ty::Enum(name) => self.enums.get(name).is_none_or(|info| {
                info.variants.iter().all(|variant| {
                    variant
                        .fields
                        .iter()
                        .all(|field| self.is_sync_depth(field, depth + 1))
                })
            }),
            Ty::Generic(name, args) => {
                if !args.iter().all(|arg| self.is_sync_depth(arg, depth + 1)) {
                    return false;
                }
                if let Some(info) = self.structs.get(name) {
                    let substitution: BTreeMap<String, Ty> = info
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    self.fields_are_sync(&info.fields, &substitution, depth + 1)
                } else if let Some(info) = self.enums.get(name) {
                    let substitution: BTreeMap<String, Ty> = info
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    info.variants.iter().all(|variant| {
                        variant.fields.iter().all(|field| {
                            self.is_sync_depth(&substitute(field, &substitution), depth + 1)
                        })
                    })
                } else {
                    false
                }
            }
        }
    }

    fn fields_are_sync(
        &self,
        fields: &[FieldInfo],
        substitution: &BTreeMap<String, Ty>,
        depth: usize,
    ) -> bool {
        fields
            .iter()
            .all(|field| self.is_sync_depth(&substitute(&field.ty, substitution), depth))
    }

    fn fields_are_send(
        &self,
        fields: &[FieldInfo],
        substitution: &BTreeMap<String, Ty>,
        depth: usize,
    ) -> bool {
        fields
            .iter()
            .all(|field| self.is_send_depth(&substitute(&field.ty, substitution), depth))
    }

    fn check_impl_coherence(
        &mut self,
        trait_name: &str,
        self_type: &Ty,
        impl_generics: &[String],
        span: Span,
        is_effect: bool,
    ) -> bool {
        if !is_effect {
            let local_trait = self.local_traits.contains(trait_name);
            let local_type = match self_type {
                Ty::Struct(name) | Ty::Generic(name, _) | Ty::Enum(name) => {
                    self.local_types.contains(name)
                }
                _ => false,
            };
            if !local_trait && !local_type {
                self.error(
                    "SAQ1032",
                    format!(
                        "orphan implementation of trait `{trait_name}` for `{}`: neither the trait nor the type is declared in this module",
                        self_type.display()
                    ),
                    span,
                );
                return false;
            }
        }
        if let Some(existing) = self.impl_records.iter().find(|record| {
            record.trait_name == trait_name
                && record.is_effect == is_effect
                && crate::ty::impl_types_overlap(
                    &record.self_ty,
                    &record.generics,
                    self_type,
                    impl_generics,
                )
                && !crate::ty::impl_allows_specialization(
                    &record.self_ty,
                    &record.generics,
                    self_type,
                    impl_generics,
                )
        }) {
            self.error(
                "SAQ1031",
                format!(
                    "conflicting implementations of `{trait_name}` for `{}`; previous implementation in module `{}`",
                    self_type.display(),
                    existing.module
                ),
                span,
            );
            return false;
        }
        let exact = format!("{trait_name}|{}", self_type.display());
        if self.trait_impls.contains(&exact) || self.effect_impls.contains(&exact) {
            self.error(
                "SAQ1031",
                format!(
                    "duplicate implementation of `{trait_name}` for `{}`",
                    self_type.display()
                ),
                span,
            );
            return false;
        }
        self.impl_records.push(TraitImplRecord {
            trait_name: trait_name.to_string(),
            self_ty: self_type.clone(),
            generics: impl_generics.to_vec(),
            module: self.module_name.clone(),
            is_effect,
        });
        true
    }

    /// Anonymous tuples are lowered to a private synthetic tuple struct. This
    /// reuses the existing tuple-struct construction, field access, layout and
    /// drop paths instead of adding a parallel aggregate representation.
    fn tuple_struct(&mut self, types: &[Ty]) -> String {
        let key = types.iter().map(Ty::display).collect::<Vec<_>>().join(",");
        let name = format!("__tuple_{}", ContentHash::new(hash_str(&key)).to_hex());
        if !self.structs.contains_key(&name) {
            self.structs.insert(
                name.clone(),
                StructInfo {
                    name: name.clone(),
                    module: self.module_name.clone(),
                    layout: StructLayout::C,
                    fields: types
                        .iter()
                        .enumerate()
                        .map(|(index, ty)| FieldInfo {
                            name: index.to_string(),
                            ty: ty.clone(),
                            index,
                            public: true,
                        })
                        .collect(),
                    lifetime_params: Vec::new(),
                    generic_params: Vec::new(),
                    generic_bounds: BTreeMap::new(),
                    invariants: Vec::new(),
                    invariant_self: None,
                    is_tuple: true,
                    non_copy: false,
                    is_public: false,
                },
            );
        }
        name
    }

    /// A slice over an array is represented as `{ base: &[T; N], start: i64,
    /// end: i64 }`. Reusing a concrete struct keeps the canonical IR and LLVM
    /// backend small while still giving slices a first-class value.
    fn slice_struct(&mut self, array_ty: &Ty) -> String {
        let name = format!(
            "__slice_{}",
            ContentHash::new(hash_str(&array_ty.display())).to_hex()
        );
        if !self.structs.contains_key(&name) {
            let fields = vec![
                FieldInfo {
                    name: "base".to_string(),
                    ty: Ty::Ref {
                        mutable: false,
                        inner: Box::new(array_ty.clone()),
                    },
                    index: 0,
                    public: true,
                },
                FieldInfo {
                    name: "start".to_string(),
                    ty: Ty::I64,
                    index: 1,
                    public: true,
                },
                FieldInfo {
                    name: "end".to_string(),
                    ty: Ty::I64,
                    index: 2,
                    public: true,
                },
            ];
            self.structs.insert(
                name.clone(),
                StructInfo {
                    name: name.clone(),
                    module: self.module_name.clone(),
                    layout: StructLayout::C,
                    fields,
                    lifetime_params: Vec::new(),
                    generic_params: Vec::new(),
                    generic_bounds: BTreeMap::new(),
                    invariants: Vec::new(),
                    invariant_self: None,
                    is_tuple: false,
                    non_copy: false,
                    is_public: false,
                },
            );
        }
        name
    }

    fn range_struct(&mut self, element_ty: &Ty) -> String {
        let name = format!(
            "__range_{}",
            ContentHash::new(hash_str(&element_ty.display())).to_hex()
        );
        if !self.structs.contains_key(&name) {
            self.structs.insert(
                name.clone(),
                StructInfo {
                    name: name.clone(),
                    module: self.module_name.clone(),
                    layout: StructLayout::C,
                    fields: vec![
                        FieldInfo {
                            name: "start".to_string(),
                            ty: element_ty.clone(),
                            index: 0,
                            public: true,
                        },
                        FieldInfo {
                            name: "end".to_string(),
                            ty: element_ty.clone(),
                            index: 1,
                            public: true,
                        },
                        FieldInfo {
                            name: "inclusive".to_string(),
                            ty: Ty::Bool,
                            index: 2,
                            public: true,
                        },
                    ],
                    lifetime_params: Vec::new(),
                    generic_params: Vec::new(),
                    generic_bounds: BTreeMap::new(),
                    invariants: Vec::new(),
                    invariant_self: None,
                    is_tuple: false,
                    non_copy: false,
                    is_public: false,
                },
            );
        }
        name
    }

    fn range_element(&self, ty: &Ty) -> Option<Ty> {
        let Ty::Struct(name) = ty else {
            return None;
        };
        if !name.starts_with("__range_") {
            return None;
        }
        let info = self.structs.get(name)?;
        if info.fields.len() == 3 && info.fields[0].name == "start" {
            Some(info.fields[0].ty.clone())
        } else {
            None
        }
    }

    fn slice_element(&self, ty: &Ty) -> Option<(Ty, Option<usize>)> {
        let Ty::Struct(name) = ty else {
            return None;
        };
        if !name.starts_with("__slice_") {
            return None;
        }
        let info = self.structs.get(name)?;
        if info.fields.len() != 3
            || info.fields[0].name != "base"
            || info.fields[1].name != "start"
            || info.fields[2].name != "end"
        {
            return None;
        }
        let Ty::Ref { inner, .. } = &info.fields[0].ty else {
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

    fn check_slice(&mut self, base: &Expr, range: &Expr, span: Span) -> TypedExpr {
        let Expr::Range {
            start,
            end,
            inclusive,
            span: range_span,
        } = range
        else {
            return TypedExpr::error(span);
        };
        if *inclusive {
            self.error(
                "SAQ1014",
                "inclusive slices are not supported yet",
                *range_span,
            );
        }
        let base = self.check_expr(base, None);
        let slice_ty = base.ty.clone();
        let (element, default_end) = match &base.ty {
            Ty::Array(element, len) => ((**element).clone(), Some(*len as i64)),
            Ty::Generic(name, args) if name == "Vec" && args.len() == 1 => (args[0].clone(), None),
            _ => {
                self.error(
                    "SAQ1004",
                    format!("cannot slice `{}`", base.ty.display()),
                    span,
                );
                return TypedExpr::error(span);
            }
        };
        let bound = |checker: &mut Self, expr: Option<&Expr>, default: Option<i64>, at: Span| {
            let value = match (expr, default) {
                (Some(expr), _) => checker.check_expr(expr, Some(&Ty::I64)),
                (None, Some(default)) => {
                    TypedExpr::new(TypedExprKind::Int(default as i128), Ty::I64, at)
                }
                (None, None) => {
                    checker.error("SAQ1014", "Vec slices require an explicit end bound", at);
                    return TypedExpr::error(at);
                }
            };
            checker.coerce_to(value, &Ty::I64)
        };
        let start = bound(self, start.as_deref(), Some(0), *range_span);
        let end = bound(self, end.as_deref(), default_end, *range_span);
        let _ = element;
        let reference = TypedExpr::new(
            TypedExprKind::Unary {
                op: UnOp::Ref,
                expr: Box::new(base),
            },
            Ty::Ref {
                mutable: false,
                inner: Box::new(slice_ty.clone()),
            },
            span,
        );
        let name = self.slice_struct(&slice_ty);
        let fields = vec![
            ("base".to_string(), reference),
            ("start".to_string(), start),
            ("end".to_string(), end),
        ];
        TypedExpr::new(
            TypedExprKind::StructInit {
                name: name.clone(),
                type_args: Vec::new(),
                fields,
            },
            Ty::Struct(name),
            span,
        )
    }

    fn resolve_type(&mut self, ty: &Type, generics: &[String]) -> Ty {
        match ty {
            Type::Path(path) => {
                let name = path.as_string();
                let args: Vec<Ty> = path
                    .args
                    .iter()
                    .map(|arg| self.resolve_type(arg, generics))
                    .collect();
                let primitive = match name.as_str() {
                    "()" => Some(Ty::Unit),
                    "bool" => Some(Ty::Bool),
                    "i8" => Some(Ty::I8),
                    "i16" => Some(Ty::I16),
                    "i32" => Some(Ty::I32),
                    "i64" => Some(Ty::I64),
                    "i128" => Some(Ty::I128),
                    "u8" => Some(Ty::U8),
                    "u16" => Some(Ty::U16),
                    "u32" => Some(Ty::U32),
                    "u64" => Some(Ty::U64),
                    "u128" => Some(Ty::U128),
                    "usize" => Some(Ty::Usize),
                    "isize" => Some(Ty::Isize),
                    "f32" => Some(Ty::F32),
                    "f64" => Some(Ty::F64),
                    "char" => Some(Ty::Char),
                    "String" => Some(Ty::String),
                    "str" => Some(Ty::Str),
                    _ => None,
                };
                if let Some(primitive) = primitive {
                    if !args.is_empty() {
                        self.error(
                            "SAQ1004",
                            format!("primitive type `{name}` cannot take type arguments"),
                            path.span,
                        );
                    }
                    return primitive;
                }
                if name == "Task" {
                    if args.len() != 1 {
                        self.error("SAQ1004", "`Task` expects one type argument", path.span);
                        return Ty::Error;
                    }
                    return Ty::Task(Box::new(args[0].clone()));
                }
                if name == "Self" {
                    if !args.is_empty() {
                        self.error("SAQ1004", "`Self` cannot take type arguments", path.span);
                    }
                    return match &self.impl_type {
                        Some(ty) => ty.clone(),
                        None => {
                            self.error("SAQ1001", "`Self` is only valid inside an impl", path.span);
                            Ty::Error
                        }
                    };
                }
                if generics.iter().any(|param| param == &name) {
                    if !args.is_empty() {
                        self.error(
                            "SAQ1004",
                            format!("generic parameter `{name}` cannot take type arguments"),
                            path.span,
                        );
                    }
                    return Ty::Param(name);
                }
                if let Some(info) = self.structs.get(&name) {
                    if info.generic_params.is_empty() {
                        if !args.is_empty() {
                            self.error(
                                "SAQ1004",
                                format!("struct `{name}` does not take type arguments"),
                                path.span,
                            );
                        }
                        return Ty::Struct(name);
                    }
                    if args.len() != info.generic_params.len() {
                        self.error(
                            "SAQ1004",
                            format!(
                                "struct `{name}` expects {} type argument(s), found {}",
                                info.generic_params.len(),
                                args.len()
                            ),
                            path.span,
                        );
                    }
                    return Ty::Generic(name, args);
                }
                if let Some(info) = self.enums.get(&name) {
                    if info.generic_params.is_empty() {
                        if !args.is_empty() {
                            self.error(
                                "SAQ1004",
                                format!("enum `{name}` does not take type arguments"),
                                path.span,
                            );
                        }
                        return Ty::Enum(name);
                    }
                    if args.len() != info.generic_params.len() {
                        self.error(
                            "SAQ1004",
                            format!(
                                "enum `{name}` expects {} type argument(s), found {}",
                                info.generic_params.len(),
                                args.len()
                            ),
                            path.span,
                        );
                    }
                    return Ty::Generic(name, args);
                }
                if name == "Box" {
                    if args.len() != 1 {
                        self.error(
                            "SAQ1004",
                            format!("`Box` expects 1 type argument, found {}", args.len()),
                            path.span,
                        );
                        return Ty::Error;
                    }
                    return Ty::Generic(name, args);
                }
                if let Some(projection) = self.resolve_projection(&name, &args, generics, path.span)
                {
                    return projection;
                }
                self.error("SAQ1001", format!("unknown type `{name}`"), path.span);
                Ty::Error
            }
            Type::Ref { mutable, inner, .. } => Ty::Ref {
                mutable: *mutable,
                inner: Box::new(self.resolve_type(inner, generics)),
            },
            Type::Pointer { mutable, inner, .. } => Ty::Ptr {
                mutable: *mutable,
                inner: Box::new(self.resolve_type(inner, generics)),
            },
            Type::Tuple(types, _) => {
                if types.is_empty() {
                    Ty::Unit
                } else {
                    let resolved = types
                        .iter()
                        .map(|ty| self.resolve_type(ty, generics))
                        .collect::<Vec<_>>();
                    let name = self.tuple_struct(&resolved);
                    Ty::Struct(name)
                }
            }
            Type::Unit(_) => Ty::Unit,
            Type::Never(_) => Ty::Never,
            Type::Fn {
                params,
                ret,
                span: _,
                ..
            } => {
                let params = params
                    .iter()
                    .map(|ty| self.resolve_type(ty, generics))
                    .collect();
                let ret = ret
                    .as_ref()
                    .map(|ty| self.resolve_type(ty, generics))
                    .unwrap_or(Ty::Unit);
                Ty::Fn {
                    params,
                    ret: Box::new(ret),
                }
            }
            Type::Infer(span) => {
                self.error(
                    "SAQ1014",
                    "`_` is only allowed in local inference positions",
                    *span,
                );
                Ty::Error
            }
            Type::Array { element, len, span } => {
                let element_ty = self.resolve_type(element, generics);
                let Some(len_expr) = len else {
                    self.error("SAQ1014", "array types require a constant length", *span);
                    return Ty::Array(Box::new(element_ty), 0);
                };
                let length = match len_expr.as_ref() {
                    Expr::Literal(Literal {
                        kind: LiteralKind::Int(raw),
                        ..
                    }) => parse_int_literal_u128(raw)
                        .and_then(|value| usize::try_from(value).ok())
                        .unwrap_or(0),
                    _ => {
                        self.error(
                            "SAQ1014",
                            "array lengths must be integer literals in v0",
                            *span,
                        );
                        0
                    }
                };
                Ty::Array(Box::new(element_ty), length)
            }
            Type::Slice(_, span) => {
                self.error("SAQ1014", "slice types are not supported yet", *span);
                Ty::Error
            }
            Type::Dyn { bounds, span } => {
                if bounds.is_empty() {
                    self.error("SAQ1022", "`dyn` requires at least one trait", *span);
                    return Ty::Error;
                }
                let mut trait_names = std::collections::BTreeSet::new();
                let mut bindings: BTreeMap<String, DynBinding> = BTreeMap::new();
                for bound in bounds {
                    let trait_name = bound.path.as_string();
                    if !self.traits.contains(&trait_name) {
                        self.error(
                            "SAQ1019",
                            format!("unknown trait `{trait_name}`"),
                            bound.span,
                        );
                        continue;
                    }
                    if let Err(reason) = self.trait_object_safety(&trait_name) {
                        self.error(
                            "SAQ1022",
                            format!("trait `{trait_name}` is not object safe: {reason}"),
                            *span,
                        );
                    }
                    trait_names.insert(trait_name.clone());
                    let closure = self
                        .trait_supertraits
                        .get(&trait_name)
                        .cloned()
                        .unwrap_or_else(|| BTreeSet::from([trait_name.clone()]));
                    for binding in &bound.bindings {
                        let owners: Vec<String> = closure
                            .iter()
                            .filter(|owner| {
                                self.trait_assoc_types.get(*owner).is_some_and(|names| {
                                    names.iter().any(|name| name == &binding.name.name)
                                })
                            })
                            .cloned()
                            .collect();
                        let Some(owner) = owners.first() else {
                            self.error(
                                "SAQ1026",
                                format!(
                                    "trait `{trait_name}` has no associated type `{}`",
                                    binding.name.name
                                ),
                                binding.span,
                            );
                            continue;
                        };
                        if owners.len() > 1 {
                            self.error(
                                "SAQ1026",
                                format!(
                                    "associated type `{}` is ambiguous across traits {}",
                                    binding.name.name,
                                    owners.join(", ")
                                ),
                                binding.span,
                            );
                            continue;
                        }
                        let params = self
                            .trait_assoc_type_params
                            .get(owner)
                            .and_then(|params| params.get(&binding.name.name))
                            .cloned()
                            .unwrap_or_default();
                        let args = binding
                            .args
                            .iter()
                            .map(|arg| self.resolve_type(arg, &[]))
                            .collect::<Vec<_>>();
                        if params.len() != args.len() {
                            self.error(
                                "SAQ1004",
                                format!(
                                    "associated type `{owner}::{}` expects {} generic argument(s), found {}",
                                    binding.name.name,
                                    params.len(),
                                    args.len()
                                ),
                                binding.span,
                            );
                            continue;
                        }
                        let assoc_text = if args.is_empty() {
                            binding.name.name.clone()
                        } else {
                            format!(
                                "{}<{}>",
                                binding.name.name,
                                args.iter().map(Ty::display).collect::<Vec<_>>().join(", ")
                            )
                        };
                        let key = format!("{owner}::{assoc_text}");
                        let ty = self.resolve_type(&binding.ty, &[]);
                        if bindings
                            .insert(key.clone(), DynBinding { args, ty })
                            .is_some()
                        {
                            self.error(
                                "SAQ1026",
                                format!("duplicate associated type binding `{key}`"),
                                binding.span,
                            );
                        }
                    }
                }
                let expanded = self.expanded_traits(&trait_names);
                for trait_name in &expanded {
                    let names = self
                        .trait_assoc_types
                        .get(trait_name)
                        .cloned()
                        .unwrap_or_default();
                    let params = self
                        .trait_assoc_type_params
                        .get(trait_name)
                        .cloned()
                        .unwrap_or_default();
                    for name in names {
                        if params.get(&name).is_some_and(|params| !params.is_empty()) {
                            continue;
                        }
                        let key = format!("{trait_name}::{name}");
                        if !bindings.contains_key(&key) {
                            self.error(
                                "SAQ1026",
                                format!(
                                    "trait object `dyn {}` must bind associated type `{trait_name}::{name}`",
                                    trait_names
                                        .iter()
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(" + ")
                                ),
                                *span,
                            );
                        }
                    }
                    // GATs are bounded by the concrete projections that the
                    // trait's object-safe method signatures actually use.
                    if let Some(methods) = self.trait_methods.get(trait_name) {
                        let mut projections = BTreeSet::new();
                        for signature in methods.values() {
                            for ty in &signature.params {
                                collect_self_gat_projections(ty, &mut projections);
                            }
                            collect_self_gat_projections(&signature.ret, &mut projections);
                        }
                        for projection in projections {
                            let key = format!("{trait_name}::{projection}");
                            if !bindings.contains_key(&key) {
                                self.error(
                                    "SAQ1026",
                                    format!(
                                        "trait object `dyn {}` must bind generic associated type `{key}`",
                                        trait_names
                                            .iter()
                                            .cloned()
                                            .collect::<Vec<_>>()
                                            .join(" + ")
                                    ),
                                    *span,
                                );
                            }
                        }
                    }
                }
                if trait_names.is_empty() {
                    Ty::Error
                } else {
                    Ty::Dyn {
                        traits: trait_names,
                        bindings,
                    }
                }
            }
        }
    }

    fn resolve_projection(
        &mut self,
        name: &str,
        args: &[Ty],
        generics: &[String],
        span: Span,
    ) -> Option<Ty> {
        let (base_name, assoc_name) = name.rsplit_once("::")?;
        let base = if base_name == "Self" {
            match self.impl_type.clone() {
                Some(ty) => ty,
                None => {
                    self.error("SAQ1001", "`Self` is only valid inside an impl", span);
                    return Some(Ty::Error);
                }
            }
        } else if generics.iter().any(|param| param == base_name) {
            Ty::Param(base_name.to_string())
        } else if let Some(info) = self.structs.get(base_name) {
            if info.generic_params.is_empty() {
                Ty::Struct(base_name.to_string())
            } else {
                Ty::Generic(base_name.to_string(), args.to_vec())
            }
        } else if let Some(info) = self.enums.get(base_name) {
            if info.generic_params.is_empty() {
                Ty::Enum(base_name.to_string())
            } else {
                Ty::Generic(base_name.to_string(), args.to_vec())
            }
        } else {
            return None;
        };
        Some(self.resolve_assoc_type(base, assoc_name, args, span))
    }

    fn resolve_assoc_type(&mut self, self_ty: Ty, assoc: &str, args: &[Ty], span: Span) -> Ty {
        if let Ty::Param(param) = &self_ty {
            let declared_traits: BTreeSet<String> = if param == "Self" {
                self.current_trait.iter().cloned().collect()
            } else {
                self.current_bounds
                    .get(param)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .collect()
            };
            let traits: Vec<String> = self.expanded_traits(&declared_traits).into_iter().collect();
            let mut candidates: Vec<String> = traits
                .into_iter()
                .filter(|trait_name| {
                    self.trait_assoc_types
                        .get(trait_name)
                        .is_some_and(|names| names.iter().any(|name| name == assoc))
                })
                .collect();
            candidates.sort();
            candidates.dedup();
            if candidates.len() > 1 {
                self.error(
                    "SAQ1026",
                    format!(
                        "associated type `{assoc}` is ambiguous for `{param}`: {}",
                        candidates.join(", ")
                    ),
                    span,
                );
                return Ty::Error;
            }
            if let Some(trait_name) = candidates.pop() {
                let declared = self
                    .trait_assoc_type_params
                    .get(&trait_name)
                    .and_then(|params| params.get(assoc))
                    .cloned()
                    .unwrap_or_default();
                if declared.len() != args.len() {
                    self.error(
                        "SAQ1004",
                        format!(
                            "associated type `{trait_name}::{assoc}` expects {} type argument(s), found {}",
                            declared.len(),
                            args.len()
                        ),
                        span,
                    );
                    return Ty::Error;
                }
                if declared.is_empty() {
                    return Ty::Param(format!("{param}::{assoc}"));
                }
                let rendered = args
                    .iter()
                    .map(|ty| ty.display())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Ty::Param(format!("{param}::{assoc}<{rendered}>"));
            }
            self.error(
                "SAQ1026",
                format!("`{}` has no associated type `{assoc}`", self_ty.display()),
                span,
            );
            return Ty::Error;
        }

        let head = match &self_ty {
            Ty::Generic(name, _) => Some(name.clone()),
            _ => None,
        };
        let mut matches: Vec<(String, Ty)> = Vec::new();
        let mut arity_error = false;
        let assoc_impls = self.assoc_impls.clone();
        for (key, binding) in &assoc_impls {
            let Some((trait_name, pattern_name)) = key.split_once('|') else {
                continue;
            };
            let mut substitution = BTreeMap::new();
            if pattern_name == self_ty.display() {
                // exact impl: no pattern substitution needed
            } else if head.as_deref() == Some(pattern_name) {
                unify_pattern(&binding.pattern, &self_ty, &mut substitution);
            } else {
                continue;
            }
            if let Some(template) = binding.templates.get(assoc) {
                if template.params.len() != args.len() {
                    if !arity_error {
                        self.error(
                            "SAQ1004",
                            format!(
                                "associated type `{trait_name}::{assoc}` expects {} type argument(s), found {}",
                                template.params.len(),
                                args.len()
                            ),
                            span,
                        );
                        arity_error = true;
                    }
                    continue;
                }
                let mut template_substitution = substitution.clone();
                for (param, arg) in template.params.iter().zip(args) {
                    template_substitution.insert(param.clone(), arg.clone());
                }
                matches.push((
                    trait_name.to_string(),
                    substitute(&template.ty, &template_substitution),
                ));
            } else if let Some(ty) = binding.types.get(assoc) {
                if !args.is_empty() {
                    if !arity_error {
                        self.error(
                            "SAQ1004",
                            format!(
                                "associated type `{trait_name}::{assoc}` does not take type arguments"
                            ),
                            span,
                        );
                        arity_error = true;
                    }
                    continue;
                }
                matches.push((trait_name.to_string(), substitute(ty, &substitution)));
            }
        }
        matches.sort_by(|left, right| left.0.cmp(&right.0));
        matches.dedup_by(|left, right| left.0 == right.0);
        match matches.len() {
            0 => {
                if !arity_error {
                    self.error(
                        "SAQ1026",
                        format!(
                            "type `{}` has no associated type `{assoc}` in scope",
                            self_ty.display()
                        ),
                        span,
                    );
                }
                Ty::Error
            }
            1 => matches.pop().expect("one match").1,
            _ => {
                self.error(
                    "SAQ1026",
                    format!(
                        "associated type `{assoc}` is ambiguous for `{}`",
                        self_ty.display()
                    ),
                    span,
                );
                Ty::Error
            }
        }
    }

    // -----------------------------------------------------------------
    // Function bodies
    // -----------------------------------------------------------------

    /// Fingerprint every world item that a function body can depend on.
    fn world_fingerprints(&self) -> BTreeMap<String, ContentHash> {
        let mut world = BTreeMap::new();
        for (name, info) in &self.structs {
            world.insert(format!("type:{name}"), fingerprint(info));
        }
        for (name, info) in &self.enums {
            world.insert(format!("type:{name}"), fingerprint(info));
        }
        for (name, signature) in &self.functions {
            world.insert(
                format!("fn:{}:{name}", signature.module),
                fingerprint(signature),
            );
        }
        for (key, (_, signature)) in &self.method_defs {
            world.insert(
                format!("method:{}:{key}", signature.module),
                fingerprint(signature),
            );
        }
        for (key, signature) in &self.external_methods {
            world.insert(
                format!("method:{}:{key}", signature.module),
                fingerprint(signature),
            );
        }
        for (name, function) in &self.externals.generic_functions {
            world.insert(
                format!("fn:{}:{name}", function.module),
                typed_signature_fingerprint(function),
            );
        }
        for (key, function) in &self.externals.generic_methods {
            world.insert(
                format!("method:{}:{key}", function.module),
                typed_signature_fingerprint(function),
            );
        }
        for trait_name in self.traits.iter().chain(self.trait_methods.keys()) {
            let methods = self.trait_methods.get(trait_name);
            let assoc_types = self.trait_assoc_types.get(trait_name);
            world.insert(
                format!("trait:{trait_name}"),
                fingerprint(&(trait_name, methods, assoc_types)),
            );
        }
        for effect in self.effects.iter().chain(self.effect_methods.keys()) {
            let methods = self.effect_methods.get(effect);
            world.insert(format!("effect:{effect}"), fingerprint(&(effect, methods)));
        }
        for key in &self.trait_impls {
            world.insert(format!("trait-impl:{key}"), presence_fingerprint(key));
        }
        for (key, binding) in &self.assoc_impls {
            world.insert(format!("assoc-impl:{key}"), fingerprint(binding));
        }
        for key in &self.effect_impls {
            world.insert(
                format!("effect-impl:{key}"),
                fingerprint(&(key, self.multi_shot_effects.contains(key))),
            );
        }
        world
    }

    fn body_cache_key(&self, function: &FnDef, key: &str) -> Option<FunctionBodyKey> {
        let body_hash = match self.source.as_ref() {
            Some(source) => {
                let text = source.get(function.span.start..function.span.end)?;
                ContentHash::new(hash_str(text))
            }
            // Without source text the AST hash is still deterministic, but it
            // includes absolute spans and therefore invalidates bodies after
            // an earlier length-changing edit.
            None => ContentHash::new(hash_canonical_json(function).ok()?),
        };
        Some(FunctionBodyKey {
            module: self.module_name.clone(),
            function: key.to_string(),
            body_hash,
            compiler: format!("saqima-typeck {}", env!("CARGO_PKG_VERSION")),
        })
    }

    fn cached_body_matches(&self, typed: &TypedFunction, key: &str, signature: &FnSig) -> bool {
        typed.module == self.module_name
            && typed.name == key
            && typed.ret == signature.ret
            && typed.is_async == signature.is_async
            && typed.ffi_contract == signature.ffi_contract
            && typed.plugin == signature.plugin
            && typed.is_public == signature.is_public
            && typed.generic_params == signature.generic_params
            && typed.generic_bounds == signature.generic_bounds
            && typed.params.len() == signature.params.len()
            && typed
                .params
                .iter()
                .zip(&signature.params)
                .all(|(param, ty)| param.ty == *ty)
    }

    fn dependencies_match(&self, dependencies: &BTreeMap<String, ContentHash>) -> bool {
        dependencies
            .iter()
            .all(|(key, hash)| self.world.get(key) == Some(hash))
    }

    fn check_or_reuse_body(
        &mut self,
        function: &FnDef,
        key: &str,
        signature: &FnSig,
    ) -> Option<TypedFunction> {
        if self.is_cancelled() {
            return None;
        }
        function.body.as_ref()?;
        let cacheable = !function.body.as_ref().is_some_and(block_has_async_block);
        let cache_key = if cacheable {
            self.body_cache_key(function, key)
        } else {
            None
        };
        if let Some(cache_key) = &cache_key {
            let cached = self
                .body_cache
                .as_ref()
                .and_then(|cache| cache.load(cache_key, &self.world));
            if let Some(mut cached) = cached {
                if self.cached_body_matches(&cached.function, key, signature)
                    && self.dependencies_match(&cached.dependencies)
                {
                    shift_function_spans(&mut cached.function, function.span);
                    self.reused_bodies.insert(key.to_string());
                    return Some(cached.function);
                }
            }
        }

        self.rechecked_bodies.insert(key.to_string());
        let diagnostics_before = self.diagnostics.len();
        let typed = self.check_function(function, key, signature)?;
        if self.diagnostics.len() == diagnostics_before {
            if let (Some(cache_key), Some(cache)) = (&cache_key, self.body_cache.as_ref()) {
                let dependencies = self.function_dependencies(&typed, signature);
                cache.store(
                    cache_key,
                    &CachedFunctionBody {
                        function: typed.clone(),
                        dependencies,
                    },
                );
            }
        }
        Some(typed)
    }

    fn function_dependencies(
        &self,
        typed: &TypedFunction,
        signature: &FnSig,
    ) -> BTreeMap<String, ContentHash> {
        let mut keys = DependencyKeys::default();
        for ty in &signature.params {
            keys.add_ty(ty);
        }
        keys.add_ty(&signature.ret);
        for bounds in signature.generic_bounds.values() {
            for bound in bounds {
                keys.add_trait(bound);
            }
        }
        for param in &typed.params {
            keys.add_ty(&param.ty);
        }
        for local in &typed.locals {
            keys.add_ty(&local.ty);
        }
        keys.add_block(&typed.body, self);
        for expr in typed.requires.iter().chain(typed.ensures.iter()) {
            keys.add_expr(expr, self);
        }
        keys.expand_impls(&self.trait_impls, &self.effect_impls, &self.assoc_impls);

        let mut dependencies = BTreeMap::new();
        for key in keys.world {
            let hash = self.world.get(&key).copied().unwrap_or(ContentHash::ZERO);
            dependencies.insert(key, hash);
        }
        dependencies
    }

    fn check_function(
        &mut self,
        function: &FnDef,
        key: &str,
        signature: &FnSig,
    ) -> Option<TypedFunction> {
        let signature = signature.clone();
        let generics = signature.generic_params.clone();
        self.process_effect_reported = false;
        self.unsafe_depth = usize::from(signature.is_unsafe);
        self.current = Some(CurrentFn {
            ret: signature.ret.clone(),
            declared_effects: signature.effects.clone(),
            inferred_effects: BTreeSet::new(),
            is_public: signature.is_public,
            is_async: signature.is_async,
            generic_params: generics.clone(),
            generic_bounds: signature.generic_bounds.clone(),
            saw_return: false,
            infer_return: false,
            inferred_return: None,
        });
        self.current_bounds = signature.generic_bounds.clone();
        let mut seen_lifetimes = BTreeSet::new();
        for lifetime in &signature.lifetime_params {
            if !seen_lifetimes.insert(lifetime.clone()) {
                self.error(
                    "SAQ1004",
                    format!("duplicate lifetime parameter `{lifetime}`"),
                    function.span,
                );
            }
        }
        self.validate_lifetime_bounds(&function.generics, &seen_lifetimes, function.span);
        for param in &function.params {
            self.validate_type_lifetimes(&param.ty, &seen_lifetimes, function.span);
            self.validate_type_lifetime_arguments(&param.ty, &seen_lifetimes, function.span);
        }
        if let Some(ret) = &function.ret {
            self.validate_type_lifetimes(ret, &seen_lifetimes, function.span);
            self.validate_type_lifetime_arguments(ret, &seen_lifetimes, function.span);
        }
        self.validate_where_clause(&function.where_clause, &seen_lifetimes);
        self.impl_type = signature.params.first().and_then(|param| match param {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. }
                if matches!(inner.as_ref(), Ty::Struct(_) | Ty::Generic(_, _)) =>
            {
                Some(inner.as_ref().clone())
            }
            _ => None,
        });
        self.current_trait = self.method_traits.get(key).cloned();
        self.scopes = vec![BTreeMap::new()];
        self.locals.clear();
        self.loop_depth = 0;

        for (index, param) in function.params.iter().enumerate() {
            let ty = signature.params.get(index).cloned().unwrap_or(Ty::Error);
            let mutable = param.is_mut
                || (param.is_self
                    && matches!(
                        signature.params.get(index),
                        Some(Ty::Ref { mutable: true, .. })
                    ));
            let local = self.add_local(&param.name.name, ty, mutable);
            let _ = local;
        }

        let has_contract =
            !function.contract.requires.is_empty() || !function.contract.ensures.is_empty();
        if has_contract && function.body.is_none() {
            self.error(
                "SAQ1028",
                "contracts require a function body".to_string(),
                function.span,
            );
        }
        let mut requires = Vec::new();
        for requirement in &function.contract.requires {
            let expr = self.check_contract_expr(requirement);
            if !compatible(&expr.ty, &Ty::Bool) {
                self.error(
                    "SAQ1038",
                    format!(
                        "`requires` expression must have type `bool`, found `{}`",
                        expr.ty.display()
                    ),
                    requirement.span(),
                );
            }
            requires.push(expr);
        }
        let mut contract_result = None;
        let mut ensures = Vec::new();
        if !function.contract.ensures.is_empty() {
            let result = self.add_local("result", signature.ret.clone(), false);
            contract_result = Some(result);
            for guarantee in &function.contract.ensures {
                let expr = self.check_contract_expr(guarantee);
                if !compatible(&expr.ty, &Ty::Bool) {
                    self.error(
                        "SAQ1038",
                        format!(
                            "`ensures` expression must have type `bool`, found `{}`",
                            expr.ty.display()
                        ),
                        guarantee.span(),
                    );
                }
                ensures.push(expr);
            }
        }

        let mut body = function
            .body
            .as_ref()
            .map(|block| self.check_block(block, Some(&signature.ret)))
            .unwrap_or(TypedBlock {
                stmts: Vec::new(),
                tail: None,
                ty: Ty::Unit,
                span: function.span,
            });

        let ret = signature.ret.clone();
        if let Some(tail) = body.tail.take() {
            let coerced = self.coerce_to(*tail, &ret);
            body.ty = coerced.ty.clone();
            body.tail = Some(Box::new(coerced));
        }
        let body_ty = body.ty.clone();
        if ret != Ty::Unit
            && body_ty != ret
            && body_ty != Ty::Never
            && body_ty != Ty::Error
            && !block_definitely_returns(&body)
        {
            self.error(
                "SAQ1011",
                format!(
                    "function `{}` returns `{}`, but its body has type `{}`",
                    function.name.name,
                    ret.display(),
                    body_ty.display()
                ),
                body.span,
            );
        }

        let effects = self
            .current
            .as_ref()
            .map(|current| {
                if current.is_public {
                    current.declared_effects.clone()
                } else {
                    current
                        .declared_effects
                        .union(&current.inferred_effects)
                        .cloned()
                        .collect()
                }
            })
            .unwrap_or_default();

        let typed = TypedFunction {
            module: self.module_name.clone(),
            name: key.to_string(),
            params: function
                .params
                .iter()
                .enumerate()
                .map(|(index, param)| TypedParam {
                    name: param.name.name.clone(),
                    ty: signature.params.get(index).cloned().unwrap_or(Ty::Error),
                    lifetime: type_lifetime(Some(&param.ty)),
                })
                .collect(),
            ret,
            return_lifetime: type_lifetime(function.ret.as_ref()),
            lifetime_bounds: lifetime_bounds(&function.generics),
            effects,
            generic_bounds: signature.generic_bounds.clone(),
            generic_params: generics,
            is_async: signature.is_async,
            is_unsafe: signature.is_unsafe,
            is_ffi_export: function.abi.as_deref() == Some("C") && function.body.is_some(),
            ffi_contract: signature.ffi_contract.clone(),
            plugin: signature.plugin.clone(),
            is_public: signature.is_public,
            locals: self.locals.clone(),
            body,
            requires,
            ensures,
            contract_result,
            span: function.span,
        };

        // Propagate inferred effects of private functions to the signature
        // table so later callers see them.  Public functions keep their
        // declared set (the checker already reports missing declarations).
        if let Some(signature) = self.functions.get_mut(key) {
            signature.effects.extend(typed.effects.iter().cloned());
        }
        if let Some((_, signature)) = self.method_defs.get_mut(key) {
            signature.effects.extend(typed.effects.iter().cloned());
        }

        self.current = None;
        self.scopes.clear();
        self.locals.clear();
        Some(typed)
    }

    /// Compute transitive effect summaries from typed bodies.
    ///
    /// Body checking is source ordered, so a private helper defined later in
    /// the file can otherwise hide its inferred effects from an earlier
    /// caller. This fixed-point pass uses the already-resolved typed call graph
    /// (including method keys) and adds only diagnostics that body checking
    /// could not already report.
    fn propagate_effect_summaries(
        &mut self,
        functions: &mut BTreeMap<String, TypedFunction>,
        methods: &mut BTreeMap<String, TypedFunction>,
    ) {
        let mut effects: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (name, signature) in &self.functions {
            effects.insert(name.clone(), signature.effects.clone());
        }
        for (name, (_, signature)) in &self.method_defs {
            effects.insert(name.clone(), signature.effects.clone());
        }
        for (name, signature) in &self.externals.functions {
            effects.insert(name.clone(), signature.effects.clone());
        }
        for (name, signature) in &self.externals.methods {
            effects.insert(name.clone(), signature.effects.clone());
        }
        for (name, function) in &self.externals.generic_functions {
            effects.insert(name.clone(), function.effects.clone());
        }
        for (name, function) in &self.externals.generic_methods {
            effects.insert(name.clone(), function.effects.clone());
        }
        for (name, function) in functions.iter().chain(methods.iter()) {
            effects
                .entry(name.clone())
                .or_default()
                .extend(function.effects.iter().cloned());
        }

        loop {
            let mut changed = false;
            for function in functions.values_mut().chain(methods.values_mut()) {
                if function.is_public {
                    continue;
                }
                let actual = effect_summary(function, &effects);
                if !actual.is_subset(&function.effects) {
                    function.effects.extend(actual);
                    changed = true;
                }
                if let Some(summary) = effects.get_mut(&function.name) {
                    let before = summary.len();
                    summary.extend(function.effects.iter().cloned());
                    changed |= summary.len() != before;
                } else {
                    effects.insert(function.name.clone(), function.effects.clone());
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        for function in functions.values().chain(methods.values()) {
            if !function.is_public {
                continue;
            }
            let actual = effect_summary(function, &effects);
            for effect in actual.difference(&function.effects) {
                let message = format!("effect `{effect}` is not declared by this public function");
                if self.diagnostics.iter().any(|diagnostic| {
                    diagnostic.code == "SAQ1012"
                        && diagnostic.message == message
                        && diagnostic.span.is_some_and(|span| {
                            span.start >= function.span.start && span.end <= function.span.end
                        })
                }) {
                    continue;
                }
                self.error("SAQ1012", message, function.span);
            }
        }
    }

    fn check_block(&mut self, block: &Block, expected: Option<&Ty>) -> TypedBlock {
        self.scopes.push(BTreeMap::new());
        let mut stmts = Vec::new();
        let mut tail: Option<Box<TypedExpr>> = None;

        for (index, stmt) in block.stmts.iter().enumerate() {
            if self.is_cancelled() {
                break;
            }
            let is_last = index + 1 == block.stmts.len();
            match stmt {
                Stmt::Let(definition) => {
                    if let Some(stmt) = self.check_let(definition) {
                        stmts.push(stmt);
                    }
                }
                Stmt::Expr { expr, semicolon } => {
                    match expr {
                        Expr::While { cond, body, span } => {
                            if let Some(stmt) = self.check_while(cond, body, *span) {
                                stmts.push(stmt);
                            }
                            continue;
                        }
                        Expr::Loop { body, span } => {
                            if let Some(stmt) = self.check_loop(body, *span) {
                                stmts.push(stmt);
                            }
                            continue;
                        }
                        Expr::For {
                            pattern,
                            iter,
                            body,
                            span,
                        } => {
                            if let Some(stmt) = self.check_for(pattern, iter, body, *span) {
                                stmts.push(stmt);
                            }
                            continue;
                        }
                        _ => {}
                    }
                    if is_last && !semicolon {
                        tail = Some(Box::new(self.check_expr(expr, expected)));
                        break;
                    }
                    let expr = self.check_expr(expr, None);
                    stmts.push(TypedStmt::Expr(expr));
                }
                Stmt::Return(value, span) => {
                    if self.handle_depth > 0 {
                        self.error(
                            "SAQ1024",
                            "`return` inside a `handle` body is not supported yet",
                            *span,
                        );
                    }
                    let infer = self
                        .current
                        .as_ref()
                        .is_some_and(|current| current.infer_return);
                    let already = self
                        .current
                        .as_ref()
                        .is_some_and(|current| current.saw_return);
                    let mut expected = self
                        .current
                        .as_ref()
                        .and_then(|current| current.inferred_return.clone());
                    if infer && already && expected.is_none() {
                        expected = Some(Ty::Unit);
                    }
                    if !infer {
                        expected = Some(self.current_ret());
                    }
                    let mut inferred_ty = None;
                    if value.is_none() {
                        if let Some(expected) = &expected {
                            if *expected != Ty::Unit {
                                self.error(
                                    "SAQ1004",
                                    format!(
                                        "return without a value, but the async block returns `{}`",
                                        expected.display()
                                    ),
                                    *span,
                                );
                            }
                        }
                    }
                    let value = value.as_ref().map(|expr| {
                        let value = self.check_expr(expr, expected.as_ref());
                        let value = if let Some(expected) = &expected {
                            if !compatible(expected, &value.ty) {
                                self.error(
                                    "SAQ1004",
                                    format!(
                                        "return type `{}` does not match `{}`",
                                        value.ty.display(),
                                        expected.display()
                                    ),
                                    *span,
                                );
                            }
                            self.coerce_to(value, expected)
                        } else {
                            value
                        };
                        inferred_ty = Some(value.ty.clone());
                        value
                    });
                    if let Some(current) = &mut self.current {
                        if infer && !current.saw_return {
                            current.inferred_return = inferred_ty;
                        }
                        current.saw_return = true;
                    }
                    stmts.push(TypedStmt::Return(value, *span));
                }
                Stmt::Break(span) => {
                    if self.loop_depth == 0 {
                        self.error("SAQ1010", "`break` outside of a loop", *span);
                    }
                    stmts.push(TypedStmt::Break(*span));
                }
                Stmt::Continue(span) => {
                    if self.loop_depth == 0 {
                        self.error("SAQ1010", "`continue` outside of a loop", *span);
                    }
                    stmts.push(TypedStmt::Continue(*span));
                }
                Stmt::Item(item) => {
                    self.error(
                        "SAQ1014",
                        format!(
                            "item `{}` inside a block is not supported yet",
                            item.name()
                                .map(|name| name.name.as_str())
                                .unwrap_or("<impl>")
                        ),
                        item.span(),
                    );
                }
            }
        }

        self.scopes.pop();
        let ty = if let Some(expr) = &tail {
            expr.ty.clone()
        } else if matches!(
            stmts.last(),
            Some(TypedStmt::Return(..))
                | Some(TypedStmt::Break(..))
                | Some(TypedStmt::Continue(..))
        ) {
            Ty::Never
        } else {
            Ty::Unit
        };

        TypedBlock {
            stmts,
            tail,
            ty,
            span: block.span,
        }
    }

    fn check_let(&mut self, definition: &LetStmt) -> Option<TypedStmt> {
        let generics = self.current_generics();
        let annotation = definition
            .ty
            .as_ref()
            .map(|ty| self.resolve_type(ty, &generics));
        let mut init = match (&definition.init, &annotation) {
            (Some(expr), Some(expected)) => Some(self.check_expr(expr, Some(expected))),
            (Some(expr), None) => Some(self.check_expr(expr, None)),
            (None, _) => None,
        };
        if let Some(expected) = &annotation {
            if let Some(value) = init.take() {
                init = Some(self.coerce_to(value, expected));
            }
        }
        let ty = match (annotation, init.as_ref().map(|expr| expr.ty.clone())) {
            (Some(annotation), Some(init_ty)) => {
                if !compatible(&annotation, &init_ty) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "cannot initialize `{}` of type `{}` with `{}`",
                            definition.name.name,
                            annotation.display(),
                            init_ty.display()
                        ),
                        definition.span,
                    );
                }
                annotation
            }
            (Some(annotation), None) => annotation,
            (None, Some(init_ty)) => init_ty,
            (None, None) => {
                self.error(
                    "SAQ1004",
                    format!(
                        "`{}` needs a type annotation or an initializer",
                        definition.name.name
                    ),
                    definition.span,
                );
                Ty::Error
            }
        };
        let local = self.add_local(&definition.name.name, ty, definition.mutable);
        Some(TypedStmt::Let {
            local,
            init,
            span: definition.span,
        })
    }

    fn check_while(&mut self, cond: &Expr, body: &Block, span: Span) -> Option<TypedStmt> {
        let cond = self.check_expr(cond, Some(&Ty::Bool));
        if !compatible(&Ty::Bool, &cond.ty) {
            self.error(
                "SAQ1004",
                format!(
                    "while condition must be `bool`, found `{}`",
                    cond.ty.display()
                ),
                cond.span,
            );
        }
        self.loop_depth += 1;
        let body = self.check_block(body, None);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        Some(TypedStmt::While { cond, body, span })
    }

    fn check_loop(&mut self, body: &Block, span: Span) -> Option<TypedStmt> {
        self.loop_depth += 1;
        let body = self.check_block(body, None);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        Some(TypedStmt::Loop { body, span })
    }

    fn check_for(
        &mut self,
        pattern: &Pattern,
        iter: &Expr,
        body: &Block,
        span: Span,
    ) -> Option<TypedStmt> {
        if let Expr::Range {
            start,
            end,
            inclusive,
            span: range_span,
        } = iter
        {
            return self.check_for_range(
                pattern,
                start.as_deref(),
                end.as_deref(),
                *inclusive,
                body,
                span,
                *range_span,
            );
        }
        let iterable = self.check_expr(iter, None);
        let iterable_ty = iterable.ty.clone();
        let element_ty = if let Some(element) = self.range_element(&iterable_ty) {
            element
        } else if let Some((element, _)) = self.slice_element(&iterable_ty) {
            element
        } else {
            match &iterable_ty {
                Ty::Array(element, _) => *element.clone(),
                Ty::Generic(name, args) if name == "Vec" && args.len() == 1 => args[0].clone(),
                Ty::Ref { inner, .. } => match inner.as_ref() {
                    Ty::Generic(name, args) if name == "Vec" && args.len() == 1 => args[0].clone(),
                    _ => {
                        if self.type_implements_iterator(&iterable_ty) {
                            return self.check_for_iterator(iterable, pattern, body, span);
                        }
                        if self.type_implements_async_iterator(&iterable_ty) {
                            return self.check_for_async_iterator(iterable, pattern, body, span);
                        }
                        self.error(
                            "SAQ1004",
                            format!("cannot iterate over `{}`", iterable_ty.display()),
                            span,
                        );
                        Ty::Error
                    }
                },
                Ty::Error => Ty::Error,
                other => {
                    if self.type_implements_iterator(other) {
                        return self.check_for_iterator(iterable, pattern, body, span);
                    }
                    if self.type_implements_async_iterator(other) {
                        return self.check_for_async_iterator(iterable, pattern, body, span);
                    }
                    self.error(
                        "SAQ1004",
                        format!("cannot iterate over `{}`", other.display()),
                        span,
                    );
                    Ty::Error
                }
            }
        };
        let name = match pattern {
            Pattern::Path(path) if path.segments.len() == 1 => path.segments[0].name.clone(),
            Pattern::Binding { name, .. } => name.name.clone(),
            Pattern::Wildcard(_) => "_".to_string(),
            other => {
                self.error(
                    "SAQ1014",
                    "`for` patterns must be a binding or `_`",
                    other.span(),
                );
                "_".to_string()
            }
        };
        self.scopes.push(BTreeMap::new());
        let local = self.add_local(&name, element_ty, false);
        self.loop_depth += 1;
        let body = self.check_block(body, None);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.scopes.pop();
        Some(TypedStmt::For {
            local,
            iter: iterable,
            body,
            span,
        })
    }

    fn type_implements_future(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => self.type_implements_future(inner),
            Ty::Param(name) => self
                .current_bounds
                .get(name)
                .is_some_and(|bounds| bounds.iter().any(|bound| bound == "Future")),
            Ty::Struct(_) | Ty::Generic(_, _) => self.type_implements_dyn("Future", ty),
            _ => false,
        }
    }

    fn check_spawn_blocking(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`spawn_blocking` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let call = Expr::Call {
            callee: Box::new(Expr::Path(Path {
                segments: vec![Ident::new("run_blocking", span)],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })),
            args: vec![args[0].clone()],
            span,
        };
        let block = Block {
            stmts: vec![Stmt::Expr {
                expr: Expr::Await {
                    expr: Box::new(call),
                    span,
                },
                semicolon: false,
            }],
            span,
        };
        let async_block = Expr::AsyncBlock { block, span };
        let spawn_call = Expr::Call {
            callee: Box::new(Expr::Path(Path {
                segments: vec![Ident::new("spawn", span)],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })),
            args: vec![async_block],
            span,
        };
        let handle_call = Expr::Call {
            callee: Box::new(Expr::Path(Path {
                segments: vec![Ident::new("join_handle", span)],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })),
            args: vec![spawn_call],
            span,
        };
        self.check_expr(&handle_call, None)
    }

    fn check_run_blocking(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`run_blocking` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let closure = self.check_expr(&args[0], None);
        let ret = match &closure.ty {
            Ty::Struct(name) => self.closure_types.get(name).and_then(|info| {
                if info.params.is_empty() {
                    Some(info.ret.clone())
                } else {
                    None
                }
            }),
            Ty::Fn { params, ret } if params.is_empty() => Some(ret.as_ref().clone()),
            _ => None,
        };
        let Some(ret) = ret else {
            self.error(
                "SAQ1004",
                "`spawn_blocking` requires a zero-argument closure returning a value",
                span,
            );
            return TypedExpr::error(span);
        };
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "run_blocking".to_string(),
                args: vec![closure],
            },
            ret,
            span,
        )
    }

    fn check_block_on(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`block_on` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        if self.current_is_async() {
            self.error(
                "SAQ1033",
                "`block_on` is only allowed in synchronous entry points",
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        if let Ty::Task(result) = &value.ty {
            let result_ty = result.as_ref().clone();
            return TypedExpr::new(
                TypedExprKind::Await {
                    expr: Box::new(value),
                },
                result_ty,
                span,
            );
        }
        if self.type_implements_future(&value.ty) || self.typed_call_is_async(&value) {
            let awaited = Expr::Await {
                expr: Box::new(args[0].clone()),
                span,
            };
            let block = Block {
                stmts: vec![Stmt::Expr {
                    expr: awaited,
                    semicolon: false,
                }],
                span,
            };
            let task = self.check_spawn(&[Expr::AsyncBlock { block, span }], span);
            let output = match &task.ty {
                Ty::Task(inner) => inner.as_ref().clone(),
                _ => Ty::Error,
            };
            return TypedExpr::new(
                TypedExprKind::Await {
                    expr: Box::new(task),
                },
                output,
                span,
            );
        }
        self.error(
            "SAQ1004",
            format!(
                "`block_on` requires a Task, a Future, or a direct async call, found `{}`",
                value.ty.display()
            ),
            span,
        );
        TypedExpr::error(span)
    }

    fn check_await_future(&mut self, future: TypedExpr, span: Span) -> TypedExpr {
        if !self.current_is_async() {
            self.error("SAQ1016", "`await` outside of an async function", span);
        }
        let future_ty = future.ty.clone();
        let raw_name = "__saq_future_raw";
        let future_name = "__saq_future";
        let value_name = "__saq_future_value";
        let context_name = "__saq_context";
        self.scopes.push(BTreeMap::new());
        let context_let = LetStmt {
            mutable: true,
            name: Ident::new(context_name, span),
            ty: None,
            init: Some(Expr::Call {
                callee: Box::new(Expr::Path(Path {
                    segments: vec![Ident::new("context_current", span)],
                    args: Vec::new(),
                    lifetime_args: Vec::new(),
                    span,
                })),
                args: Vec::new(),
                span,
            }),
            span,
        };
        let context_stmt = self.check_let(&context_let);
        let raw_local = self.add_local(raw_name, future.ty.clone(), true);
        let pin_call = Expr::Call {
            callee: Box::new(Expr::Path(Path {
                segments: vec![Ident::new("pin_future", span)],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })),
            args: vec![Expr::Path(Path {
                segments: vec![Ident::new(raw_name, span)],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })],
            span,
        };
        let pinned = self.check_expr(&pin_call, None);
        let future_local = self.add_local(future_name, pinned.ty.clone(), true);
        let as_mut_call = Expr::Call {
            callee: Box::new(Expr::Path(Path {
                segments: vec![Ident::new("pin_as_mut", span)],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })),
            args: vec![Expr::Unary {
                op: UnOp::RefMut,
                expr: Box::new(Expr::Path(Path {
                    segments: vec![Ident::new(future_name, span)],
                    args: Vec::new(),
                    lifetime_args: Vec::new(),
                    span,
                })),
                span,
            }],
            span,
        };
        let poll_call = Expr::Call {
            callee: Box::new(Expr::Field {
                base: Box::new(as_mut_call),
                field: Ident::new("poll", span),
                span,
            }),
            args: vec![Expr::Unary {
                op: UnOp::RefMut,
                expr: Box::new(Expr::Path(Path {
                    segments: vec![Ident::new(context_name, span)],
                    args: Vec::new(),
                    lifetime_args: Vec::new(),
                    span,
                })),
                span,
            }],
            span,
        };
        let poll = self.check_expr(&poll_call, None);
        let poll_name = match &poll.ty {
            Ty::Generic(name, args)
                if (name == "Poll" || name.ends_with("::Poll")) && args.len() == 1 =>
            {
                name.clone()
            }
            Ty::Enum(name) if name == "Poll" || name.ends_with("::Poll") => name.clone(),
            other => {
                self.error(
                    "SAQ1004",
                    format!(
                        "`Future::poll` must return `Poll<T>`, found `{}`",
                        other.display()
                    ),
                    span,
                );
                self.scopes.pop();
                return TypedExpr::error(span);
            }
        };
        let output_ty = self.resolve_assoc_type(future_ty, "Output", &[], span);
        let value_local = self.add_local(value_name, output_ty.clone(), true);
        let ready_local = self.add_local("__saq_future_ready", output_ty.clone(), false);
        let task_park = TypedExpr::new(
            TypedExprKind::Builtin {
                name: "task_park".to_string(),
                args: Vec::new(),
            },
            Ty::Unit,
            span,
        );
        let pending_wait = TypedExpr::new(
            TypedExprKind::Await {
                expr: Box::new(task_park),
            },
            Ty::Unit,
            span,
        );
        let ready_arm = TypedArm {
            pattern: TypedPattern::EnumVariant {
                enum_name: poll_name.clone(),
                variant: "Ready".to_string(),
                fields: vec![TypedPattern::Binding(ready_local)],
            },
            guard: None,
            body: TypedExpr::new(
                TypedExprKind::Block(TypedBlock {
                    stmts: vec![
                        TypedStmt::Expr(TypedExpr::new(
                            TypedExprKind::Assign {
                                target: Box::new(TypedExpr::new(
                                    TypedExprKind::Local(value_local),
                                    output_ty.clone(),
                                    span,
                                )),
                                value: Box::new(TypedExpr::new(
                                    TypedExprKind::Local(ready_local),
                                    output_ty.clone(),
                                    span,
                                )),
                            },
                            Ty::Unit,
                            span,
                        )),
                        TypedStmt::Expr(TypedExpr::new(TypedExprKind::Break, Ty::Never, span)),
                    ],
                    tail: None,
                    ty: Ty::Unit,
                    span,
                }),
                Ty::Unit,
                span,
            ),
            span,
        };
        let pending_arm = TypedArm {
            pattern: TypedPattern::EnumVariant {
                enum_name: poll_name,
                variant: "Pending".to_string(),
                fields: Vec::new(),
            },
            guard: None,
            body: TypedExpr::new(
                TypedExprKind::Block(TypedBlock {
                    stmts: vec![TypedStmt::Expr(pending_wait)],
                    tail: None,
                    ty: Ty::Unit,
                    span,
                }),
                Ty::Unit,
                span,
            ),
            span,
        };
        let poll_match = TypedExpr::new(
            TypedExprKind::Match {
                scrutinee: Box::new(poll),
                arms: vec![ready_arm, pending_arm],
            },
            Ty::Unit,
            span,
        );
        let loop_body = TypedBlock {
            stmts: vec![TypedStmt::Expr(poll_match)],
            tail: None,
            ty: Ty::Unit,
            span,
        };
        let mut block_stmts = Vec::new();
        if let Some(context_stmt) = context_stmt {
            block_stmts.push(context_stmt);
        }
        block_stmts.push(TypedStmt::Let {
            local: raw_local,
            init: Some(future),
            span,
        });
        block_stmts.push(TypedStmt::Let {
            local: future_local,
            init: Some(pinned),
            span,
        });
        block_stmts.push(TypedStmt::Let {
            local: value_local,
            init: None,
            span,
        });
        block_stmts.push(TypedStmt::Loop {
            body: loop_body,
            span,
        });
        let block = TypedBlock {
            stmts: block_stmts,
            tail: Some(Box::new(TypedExpr::new(
                TypedExprKind::Local(value_local),
                output_ty.clone(),
                span,
            ))),
            ty: output_ty.clone(),
            span,
        };
        self.scopes.pop();
        TypedExpr::new(TypedExprKind::Block(block), output_ty, span)
    }

    fn type_implements_iterator(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => self.type_implements_iterator(inner),
            Ty::Struct(_) | Ty::Generic(_, _) => self.type_implements_dyn("Iterator", ty),
            _ => false,
        }
    }

    fn type_implements_async_iterator(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => {
                self.type_implements_async_iterator(inner)
            }
            Ty::Struct(_) | Ty::Generic(_, _) => self.type_implements_dyn("AsyncIterator", ty),
            _ => false,
        }
    }

    fn check_for_async_iterator(
        &mut self,
        iterable: TypedExpr,
        pattern: &Pattern,
        body: &Block,
        span: Span,
    ) -> Option<TypedStmt> {
        if !self.current_is_async() {
            self.error(
                "SAQ1016",
                "`for` over an AsyncIterator requires an async function",
                span,
            );
            return None;
        }
        let iterator_name = "__saq_async_iterator";
        self.scopes.push(BTreeMap::new());
        let iterator_local = self.add_local(iterator_name, iterable.ty.clone(), true);
        let next_call = Expr::Call {
            callee: Box::new(Expr::Field {
                base: Box::new(Expr::Path(Path {
                    segments: vec![Ident::new(iterator_name, span)],
                    args: Vec::new(),
                    lifetime_args: Vec::new(),
                    span,
                })),
                field: Ident::new("next", span),
                span,
            }),
            args: Vec::new(),
            span,
        };
        let next = self.check_expr(
            &Expr::Await {
                expr: Box::new(next_call),
                span,
            },
            None,
        );
        let (step_name, item_ty) = match &next.ty {
            Ty::Generic(name, args)
                if (name == "AsyncNext" || name.ends_with("::AsyncNext")) && args.len() == 1 =>
            {
                (name.clone(), args[0].clone())
            }
            Ty::Enum(name) if name == "AsyncNext" || name.ends_with("::AsyncNext") => {
                (name.clone(), Ty::Unit)
            }
            other => {
                self.error(
                    "SAQ1004",
                    format!(
                        "`AsyncIterator::next` must return `AsyncNext<T>`, found `{}`",
                        other.display()
                    ),
                    span,
                );
                self.scopes.pop();
                return None;
            }
        };
        let binding_name = match pattern {
            Pattern::Path(path) if path.segments.len() == 1 => path.segments[0].name.clone(),
            Pattern::Binding { name, .. } => name.name.clone(),
            Pattern::Wildcard(_) => "_".to_string(),
            other => {
                self.error(
                    "SAQ1014",
                    "`for` patterns must be a binding or `_`",
                    other.span(),
                );
                "_".to_string()
            }
        };
        self.scopes.push(BTreeMap::new());
        let pattern = if binding_name == "_" {
            TypedPattern::Wildcard
        } else {
            let local = self.add_local(&binding_name, item_ty, false);
            TypedPattern::Binding(local)
        };
        self.loop_depth += 1;
        let mut body_block = self.check_block(body, None);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.scopes.pop();
        if let Some(tail) = body_block.tail.take() {
            body_block.stmts.push(TypedStmt::Expr(*tail));
        }
        body_block.ty = Ty::Unit;
        let item_arm = TypedArm {
            pattern: TypedPattern::EnumVariant {
                enum_name: step_name.clone(),
                variant: "Item".to_string(),
                fields: vec![pattern],
            },
            guard: None,
            body: TypedExpr::new(TypedExprKind::Block(body_block), Ty::Unit, body.span),
            span,
        };
        let done_arm = TypedArm {
            pattern: TypedPattern::EnumVariant {
                enum_name: step_name,
                variant: "Done".to_string(),
                fields: Vec::new(),
            },
            guard: None,
            body: TypedExpr::new(TypedExprKind::Break, Ty::Never, span),
            span,
        };
        let match_expr = TypedExpr::new(
            TypedExprKind::Match {
                scrutinee: Box::new(next),
                arms: vec![item_arm, done_arm],
            },
            Ty::Unit,
            span,
        );
        let loop_body = TypedBlock {
            stmts: vec![TypedStmt::Expr(match_expr)],
            tail: None,
            ty: Ty::Unit,
            span,
        };
        let block = TypedBlock {
            stmts: vec![
                TypedStmt::Let {
                    local: iterator_local,
                    init: Some(iterable),
                    span,
                },
                TypedStmt::Loop {
                    body: loop_body,
                    span,
                },
            ],
            tail: None,
            ty: Ty::Unit,
            span,
        };
        self.scopes.pop();
        Some(TypedStmt::Expr(TypedExpr::new(
            TypedExprKind::Block(block),
            Ty::Unit,
            span,
        )))
    }

    fn check_for_iterator(
        &mut self,
        iterable: TypedExpr,
        pattern: &Pattern,
        body: &Block,
        span: Span,
    ) -> Option<TypedStmt> {
        let iterator_name = "__saq_iterator";
        self.scopes.push(BTreeMap::new());
        let iterator_local = self.add_local(iterator_name, iterable.ty.clone(), true);
        let next_call = Expr::Call {
            callee: Box::new(Expr::Field {
                base: Box::new(Expr::Path(Path {
                    segments: vec![Ident::new(iterator_name, span)],
                    args: Vec::new(),
                    lifetime_args: Vec::new(),
                    span,
                })),
                field: Ident::new("next", span),
                span,
            }),
            args: Vec::new(),
            span,
        };
        let next = self.check_expr(&next_call, None);
        let (option_name, item_ty) = match &next.ty {
            Ty::Generic(name, args)
                if (name == "Option" || name.ends_with("::Option")) && args.len() == 1 =>
            {
                (name.clone(), args[0].clone())
            }
            Ty::Enum(name) if name == "Option" || name.ends_with("::Option") => {
                (name.clone(), Ty::Unit)
            }
            other => {
                self.error(
                    "SAQ1004",
                    format!(
                        "`Iterator::next` must return `Option<T>`, found `{}`",
                        other.display()
                    ),
                    span,
                );
                self.scopes.pop();
                return None;
            }
        };
        let binding_name = match pattern {
            Pattern::Path(path) if path.segments.len() == 1 => path.segments[0].name.clone(),
            Pattern::Binding { name, .. } => name.name.clone(),
            Pattern::Wildcard(_) => "_".to_string(),
            other => {
                self.error(
                    "SAQ1014",
                    "`for` patterns must be a binding or `_`",
                    other.span(),
                );
                "_".to_string()
            }
        };
        self.scopes.push(BTreeMap::new());
        let pattern = if binding_name == "_" {
            TypedPattern::Wildcard
        } else {
            let local = self.add_local(&binding_name, item_ty, false);
            TypedPattern::Binding(local)
        };
        self.loop_depth += 1;
        let mut body_block = self.check_block(body, None);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.scopes.pop();
        if let Some(tail) = body_block.tail.take() {
            body_block.stmts.push(TypedStmt::Expr(*tail));
        }
        body_block.ty = Ty::Unit;
        let some_pattern = TypedPattern::EnumVariant {
            enum_name: option_name.clone(),
            variant: "Some".to_string(),
            fields: vec![pattern],
        };
        let none_pattern = TypedPattern::EnumVariant {
            enum_name: option_name,
            variant: "None".to_string(),
            fields: Vec::new(),
        };
        let some_arm = TypedArm {
            pattern: some_pattern,
            guard: None,
            body: TypedExpr::new(TypedExprKind::Block(body_block), Ty::Unit, body.span),
            span,
        };
        let none_arm = TypedArm {
            pattern: none_pattern,
            guard: None,
            body: TypedExpr::new(TypedExprKind::Break, Ty::Never, span),
            span,
        };
        let match_expr = TypedExpr::new(
            TypedExprKind::Match {
                scrutinee: Box::new(next),
                arms: vec![some_arm, none_arm],
            },
            Ty::Unit,
            span,
        );
        let loop_body = TypedBlock {
            stmts: vec![TypedStmt::Expr(match_expr)],
            tail: None,
            ty: Ty::Unit,
            span,
        };
        let block = TypedBlock {
            stmts: vec![
                TypedStmt::Let {
                    local: iterator_local,
                    init: Some(iterable),
                    span,
                },
                TypedStmt::Loop {
                    body: loop_body,
                    span,
                },
            ],
            tail: None,
            ty: Ty::Unit,
            span,
        };
        self.scopes.pop();
        Some(TypedStmt::Expr(TypedExpr::new(
            TypedExprKind::Block(block),
            Ty::Unit,
            span,
        )))
    }

    #[allow(clippy::too_many_arguments)]
    fn check_for_range(
        &mut self,
        pattern: &Pattern,
        start: Option<&Expr>,
        end: Option<&Expr>,
        inclusive: bool,
        body: &Block,
        span: Span,
        range_span: Span,
    ) -> Option<TypedStmt> {
        let (Some(start), Some(end)) = (start, end) else {
            self.error(
                "SAQ1014",
                "open-ended range `for` loops are not supported".to_string(),
                range_span,
            );
            return None;
        };
        let start = self.check_expr(start, None);
        let end = self.check_expr(end, None);
        let index_ty = match (&start.ty, &end.ty) {
            (Ty::I32, Ty::I32) => Ty::I32,
            (Ty::I32, Ty::I64) | (Ty::I64, Ty::I32) | (Ty::I64, Ty::I64) => Ty::I64,
            _ => {
                self.error(
                    "SAQ1004",
                    format!(
                        "`for` range bounds must be i32 or i64, found `{}` and `{}`",
                        start.ty.display(),
                        end.ty.display()
                    ),
                    range_span,
                );
                return None;
            }
        };
        let start = self.coerce_to(start, &index_ty);
        let end = self.coerce_to(end, &index_ty);
        let name = match pattern {
            Pattern::Path(path) if path.segments.len() == 1 => path.segments[0].name.clone(),
            Pattern::Binding { name, .. } => name.name.clone(),
            Pattern::Wildcard(_) => "_".to_string(),
            other => {
                self.error(
                    "SAQ1014",
                    "`for` patterns must be a binding or `_`",
                    other.span(),
                );
                "_".to_string()
            }
        };
        self.scopes.push(BTreeMap::new());
        let end_local = self.add_local("__saq_range_end", index_ty.clone(), false);
        let index_local = self.add_local("__saq_range_index", index_ty.clone(), true);
        self.scopes.push(BTreeMap::new());
        let local = self.add_local(&name, index_ty.clone(), false);
        self.loop_depth += 1;
        let body_block = self.check_block(body, None);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.scopes.pop();
        self.scopes.pop();

        let index_value =
            || TypedExpr::new(TypedExprKind::Local(index_local), index_ty.clone(), span);
        let end_value = || TypedExpr::new(TypedExprKind::Local(end_local), index_ty.clone(), span);
        let mut loop_stmts = Vec::new();
        loop_stmts.push(TypedStmt::Let {
            local,
            init: Some(index_value()),
            span,
        });
        let increment = TypedExpr::new(
            TypedExprKind::Binary {
                op: BinOp::Add,
                lhs: Box::new(index_value()),
                rhs: Box::new(TypedExpr::new(
                    TypedExprKind::Int(1),
                    index_ty.clone(),
                    span,
                )),
            },
            index_ty.clone(),
            span,
        );
        loop_stmts.push(TypedStmt::Expr(TypedExpr::new(
            TypedExprKind::Assign {
                target: Box::new(index_value()),
                value: Box::new(increment),
            },
            Ty::Unit,
            span,
        )));
        loop_stmts.extend(body_block.stmts);
        let loop_body = TypedBlock {
            stmts: loop_stmts,
            tail: body_block.tail,
            ty: body_block.ty,
            span: body.span,
        };
        let cond = TypedExpr::new(
            TypedExprKind::Binary {
                op: if inclusive { BinOp::Le } else { BinOp::Lt },
                lhs: Box::new(index_value()),
                rhs: Box::new(end_value()),
            },
            Ty::Bool,
            span,
        );
        let stmts = vec![
            TypedStmt::Let {
                local: end_local,
                init: Some(end),
                span,
            },
            TypedStmt::Let {
                local: index_local,
                init: Some(start),
                span,
            },
            TypedStmt::While {
                cond,
                body: loop_body,
                span,
            },
        ];
        let block = TypedBlock {
            stmts,
            tail: None,
            ty: Ty::Unit,
            span: range_span,
        };
        Some(TypedStmt::Expr(TypedExpr::new(
            TypedExprKind::Block(block),
            Ty::Unit,
            span,
        )))
    }

    // -----------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------

    fn check_expr(&mut self, expr: &Expr, expected: Option<&Ty>) -> TypedExpr {
        if self.is_cancelled() {
            return TypedExpr::error(expr.span());
        }
        match expr {
            Expr::Literal(literal) => self.check_literal(literal, expected),
            Expr::Path(path) => self.check_path(path, expected),
            Expr::Closure {
                params,
                ret,
                body,
                span,
            } => self.check_closure(params, ret.as_ref(), body, *span, expected),
            Expr::Call { callee, args, span } => self.check_call(callee, args, *span, expected),
            Expr::Binary { op, lhs, rhs, span } => self.check_binary(*op, lhs, rhs, *span),
            Expr::Unary { op, expr, span } => self.check_unary(*op, expr, *span, expected),
            Expr::Assign {
                target,
                value,
                span,
            } => self.check_assign(target, value, *span),
            Expr::Field { base, field, span } => self.check_field(base, field, *span),
            Expr::StructInit { path, fields, span } => {
                self.check_struct_init(path, fields, *span, expected)
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                span,
            } => self.check_if(cond, then_branch, else_branch.as_deref(), *span),
            Expr::Match {
                scrutinee,
                arms,
                span,
            } => self.check_match(scrutinee, arms, *span, expected),
            Expr::While { cond, body, span } => {
                self.check_while(cond, body, *span);
                TypedExpr::new(TypedExprKind::Unit, Ty::Unit, *span)
            }
            Expr::Loop { body, span } => {
                self.check_loop(body, *span);
                TypedExpr::new(TypedExprKind::Unit, Ty::Unit, *span)
            }
            Expr::For {
                pattern,
                iter,
                body,
                span,
            } => {
                self.check_for(pattern, iter, body, *span);
                TypedExpr::new(TypedExprKind::Unit, Ty::Unit, *span)
            }
            Expr::Handle {
                effect,
                handler,
                body,
                span,
            } => {
                let effect_name = effect.as_string();
                if !self.effects.contains(&effect_name) {
                    self.error(
                        "SAQ1019",
                        format!("unknown effect `{effect_name}`"),
                        effect.span,
                    );
                }
                let handler = self.check_expr(handler, None);
                let handler_type = match &handler.ty {
                    Ty::Struct(name) | Ty::Generic(name, _) => Some(name.clone()),
                    _ => None,
                };
                if let Some(type_name) = &handler_type {
                    let exact = format!("{}|{}", effect_name, handler.ty.display());
                    let head = format!("{effect_name}|{type_name}");
                    if !self.effect_impls.contains(&exact) && !self.effect_impls.contains(&head) {
                        self.error(
                            "SAQ1023",
                            format!(
                                "handler type `{type_name}` does not implement effect `{effect_name}`"
                            ),
                            handler.span,
                        );
                    }
                } else {
                    self.error(
                        "SAQ1023",
                        format!(
                            "effect handler must be a struct value, found `{}`",
                            handler.ty.display()
                        ),
                        handler.span,
                    );
                }
                let multi_shot = handler_type.as_ref().is_some_and(|type_name| {
                    let exact = format!("{effect_name}|{}", handler.ty.display());
                    let head = format!("{effect_name}|{type_name}");
                    self.multi_shot_effects.contains(&exact)
                        || self.multi_shot_effects.contains(&head)
                });
                self.handled_effects
                    .push(BTreeSet::from([effect_name.clone()]));
                self.handle_depth += 1;
                let body = self.check_block(body, None);
                self.handle_depth = self.handle_depth.saturating_sub(1);
                self.handled_effects.pop();
                if multi_shot {
                    if !multi_shot_value_ty(&body.ty) {
                        self.error(
                            "SAQ1028",
                            "multi-shot handle bodies do not support this result type yet",
                            *span,
                        );
                    }
                    if typed_block_has_return(&body) {
                        self.error(
                            "SAQ1028",
                            "`return` inside a multi-shot handle body is not supported",
                            *span,
                        );
                    }
                }
                let ty = body.ty.clone();
                TypedExpr::new(
                    TypedExprKind::HandleEffect {
                        effect: effect_name,
                        handler: Box::new(handler),
                        body,
                    },
                    ty,
                    *span,
                )
            }
            Expr::Catch {
                body,
                param,
                handler,
                span,
            } => {
                let body_locals_before = self.locals.len();
                let body = self.check_block(body, expected);
                let body_local_count = self.locals.len() - body_locals_before;
                self.scopes.push(BTreeMap::new());
                let local = self.add_local(&param.name, Ty::String, false);
                let saved_depth = self.catch_handler_depth;
                let saved_resume = self.saw_panic_resume;
                self.catch_handler_depth += 1;
                self.saw_panic_resume = false;
                let handler = self.check_block(handler, expected);
                let resumable = self.saw_panic_resume;
                self.catch_handler_depth = saved_depth;
                self.saw_panic_resume = saved_resume;
                self.scopes.pop();
                let ty = if resumable {
                    if body_local_count > 0 {
                        self.error(
                            "SAQ1028",
                            "a resumable catch body cannot declare locals; assign to an outer `var` instead",
                            *span,
                        );
                    }
                    if body.ty != Ty::Unit {
                        self.error(
                            "SAQ1028",
                            format!(
                                "a resumable catch body must have type `()`, found `{}`",
                                body.ty.display()
                            ),
                            *span,
                        );
                    }
                    Ty::Unit
                } else if compatible(&body.ty, &handler.ty) {
                    body.ty.clone()
                } else if compatible(&handler.ty, &body.ty) {
                    handler.ty.clone()
                } else {
                    self.error(
                        "SAQ1004",
                        format!(
                            "catch body has type `{}` but handler has type `{}`",
                            body.ty.display(),
                            handler.ty.display()
                        ),
                        *span,
                    );
                    Ty::Error
                };
                let state = self.add_local(&format!("__catch_state_{}", span.start), Ty::I32, true);
                let result =
                    self.add_local(&format!("__catch_result_{}", span.start), ty.clone(), true);
                let resume_state = resumable.then(|| {
                    self.add_local(
                        &format!("__catch_resume_state_{}", span.start),
                        Ty::I32,
                        true,
                    )
                });
                TypedExpr::new(
                    TypedExprKind::Catch {
                        body,
                        param: local,
                        state,
                        result,
                        handler,
                        resumable,
                        resume_state,
                    },
                    ty,
                    *span,
                )
            }
            Expr::UnsafeBlock { block, .. } => {
                self.unsafe_depth += 1;
                let block = self.check_block(block, expected);
                self.unsafe_depth -= 1;
                let ty = block.ty.clone();
                let span = block.span;
                TypedExpr::new(TypedExprKind::Block(block), ty, span)
            }
            Expr::Block(block) => {
                let block = self.check_block(block, expected);
                let ty = block.ty.clone();
                let span = block.span;
                TypedExpr::new(TypedExprKind::Block(block), ty, span)
            }
            Expr::Scope { block, span } => {
                let block = self.check_block(block, expected);
                let ty = block.ty.clone();
                TypedExpr::new(TypedExprKind::Scope { block }, ty, *span)
            }
            Expr::Process { block, span } => {
                let block = self.check_block(block, expected);
                let ty = block.ty.clone();
                TypedExpr::new(TypedExprKind::Process { block }, ty, *span)
            }
            Expr::AsyncBlock { block, span } => self.check_async_block(block, *span),
            Expr::Await { expr, span } => {
                if self.checking_contract {
                    self.error(
                        "SAQ1028",
                        "contract expressions cannot use `await`".to_string(),
                        *span,
                    );
                }
                let inner = self.check_expr(expr, None);
                if let Ty::Task(result) = &inner.ty {
                    let result_ty = result.as_ref().clone();
                    return TypedExpr::new(
                        TypedExprKind::Await {
                            expr: Box::new(inner),
                        },
                        result_ty,
                        *span,
                    );
                }
                let async_call = self.typed_call_is_async(&inner)
                    || matches!(
                        &inner.kind,
                        TypedExprKind::Call { function, .. }
                            if function.starts_with("__saq_async_block_")
                    );
                if !async_call && self.type_implements_future(&inner.ty) {
                    return self.check_await_future(inner, *span);
                }
                if !self.current_is_async() {
                    self.error("SAQ1016", "`await` outside of an async function", *span);
                }
                let suspension_builtin = matches!(
                    &inner.kind,
                    TypedExprKind::Builtin { name, .. }
                        if matches!(
                            name.as_str(),
                            "yield_now"
                                | "timer_sleep_ms"
                                | "timer_park"
                                | "task_park"
                                | "wait_io"
                        )
                );
                // v0 supports `await sync_call()` as an eager bridge; existing
                // code and tests rely on that.  Rejecting primitives/aggregates
                // catches the actual mistake (`5.await`, `bool.await`) without
                // breaking the documented sync bridge.
                let is_call = matches!(&inner.kind, TypedExprKind::Call { .. })
                    || matches!(&**expr, Expr::Call { .. });
                if !suspension_builtin && !is_call {
                    self.error(
                        "SAQ1016",
                        format!(
                            "`await` requires a task, future, or async call; found `{}`",
                            inner.ty.display()
                        ),
                        *span,
                    );
                    return TypedExpr::new(
                        TypedExprKind::Await {
                            expr: Box::new(inner),
                        },
                        Ty::Error,
                        *span,
                    );
                }
                let ty = inner.ty.clone();
                TypedExpr::new(
                    TypedExprKind::Await {
                        expr: Box::new(inner),
                    },
                    ty,
                    *span,
                )
            }
            Expr::Try { expr, span } => {
                let inner = self.check_expr(expr, None);
                let ret = self.current_ret();
                let mut converter = None;
                let ty = match &inner.ty {
                    Ty::Enum(name) | Ty::Generic(name, _) => {
                        let info = self.enums.get(name).cloned();
                        let substitution: BTreeMap<String, Ty> = match &inner.ty {
                            Ty::Generic(_, args) => info
                                .as_ref()
                                .map(|info| {
                                    info.generic_params
                                        .iter()
                                        .cloned()
                                        .zip(args.iter().cloned())
                                        .collect()
                                })
                                .unwrap_or_default(),
                            _ => BTreeMap::new(),
                        };
                        let field_of = |variant: &str| {
                            info.as_ref()
                                .and_then(|info| info.variant(variant))
                                .and_then(|variant| variant.fields.first())
                                .map(|ty| substitute(ty, &substitution))
                        };
                        let ok = field_of("Ok");
                        let err = field_of("Err");
                        let some = field_of("Some");
                        let none = info
                            .as_ref()
                            .and_then(|info| info.variant("None"))
                            .is_some();
                        let (inner_ok, inner_err) = if let (Some(ok), Some(err)) = (ok, err) {
                            (Some(ok), Some(err))
                        } else if none {
                            (some, None)
                        } else {
                            (None, None)
                        };
                        let Some(inner_ok) = inner_ok else {
                            self.error(
                                "SAQ1017",
                                "`?` requires an enum with `Ok`/`Err` or `Some`/`None` variants",
                                *span,
                            );
                            return TypedExpr::error(*span);
                        };
                        if ret == inner.ty {
                            inner_ok
                        } else {
                            let ret_info = match &ret {
                                Ty::Enum(ret_name) | Ty::Generic(ret_name, _) => {
                                    self.enums.get(ret_name).cloned()
                                }
                                _ => None,
                            };
                            let ret_substitution: BTreeMap<String, Ty> = match &ret {
                                Ty::Generic(_, args) => ret_info
                                    .as_ref()
                                    .map(|info| {
                                        info.generic_params
                                            .iter()
                                            .cloned()
                                            .zip(args.iter().cloned())
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                                _ => BTreeMap::new(),
                            };
                            let ret_field = |variant: &str| {
                                ret_info
                                    .as_ref()
                                    .and_then(|info| info.variant(variant))
                                    .and_then(|variant| variant.fields.first())
                                    .map(|ty| substitute(ty, &ret_substitution))
                            };
                            let ret_ok = ret_field("Ok");
                            let ret_err = ret_field("Err");
                            if let (Some(ret_ok), Some(inner_err), Some(ret_err)) =
                                (ret_ok, inner_err, ret_err)
                            {
                                if !compatible(&ret_ok, &inner_ok) {
                                    self.error(
                                        "SAQ1017",
                                        format!(
                                            "`?` success type `{}` does not match return type `{}`",
                                            inner_ok.display(),
                                            ret_ok.display()
                                        ),
                                        *span,
                                    );
                                }
                                if ret_err == inner_err {
                                    inner_ok
                                } else if let Some((_, signature)) =
                                    self.lookup_method(&inner_err, "into_error")
                                {
                                    let receiver = signature.params.first();
                                    if !signature.generic_params.is_empty()
                                        || !receiver.is_some_and(|receiver| {
                                            compatible(receiver, &inner_err)
                                        })
                                        || !compatible(&signature.ret, &ret_err)
                                    {
                                        self.error(
                                            "SAQ1017",
                                            format!(
                                                "`into_error` on `{}` must take `self` and return `{}`",
                                                inner_err.display(),
                                                ret_err.display()
                                            ),
                                            *span,
                                        );
                                    } else {
                                        converter = Some((
                                            signature.module.clone(),
                                            signature.name.clone(),
                                        ));
                                    }
                                    inner_ok
                                } else {
                                    self.error(
                                        "SAQ1017",
                                        format!(
                                            "`?` cannot convert error `{}` to `{}`; define `{}.into_error(self) -> {}`",
                                            inner_err.display(),
                                            ret_err.display(),
                                            inner_err.display(),
                                            ret_err.display()
                                        ),
                                        *span,
                                    );
                                    Ty::Error
                                }
                            } else {
                                self.error(
                                    "SAQ1017",
                                    format!(
                                        "`?` in a function returning `{}` needs a matching Result return type",
                                        ret.display()
                                    ),
                                    *span,
                                );
                                Ty::Error
                            }
                        }
                    }
                    Ty::Error => Ty::Error,
                    other => {
                        self.error(
                            "SAQ1017",
                            format!(
                                "`?` requires a Result-like enum, found `{}`",
                                other.display()
                            ),
                            *span,
                        );
                        Ty::Error
                    }
                };
                TypedExpr::new(
                    TypedExprKind::Try {
                        expr: Box::new(inner),
                        converter,
                    },
                    ty,
                    *span,
                )
            }
            Expr::Cast { expr, ty, span } => {
                let inner = self.check_expr(expr, None);
                let generics = self.current_generics();
                let target = self.resolve_type(ty, &generics);
                if !inner.ty.is_numeric() || !target.is_numeric() {
                    self.error(
                        "SAQ1004",
                        format!(
                            "cannot cast `{}` to `{}`",
                            inner.ty.display(),
                            target.display()
                        ),
                        *span,
                    );
                }
                TypedExpr::new(
                    TypedExprKind::Cast {
                        expr: Box::new(inner),
                    },
                    target,
                    *span,
                )
            }
            Expr::Return(value, span) => {
                if self.handle_depth > 0 {
                    self.error(
                        "SAQ1024",
                        "`return` inside a `handle` body is not supported yet",
                        *span,
                    );
                }
                let ret = self.current_ret();
                let value = value.as_ref().map(|expr| {
                    let value = self.check_expr(expr, Some(&ret));
                    self.coerce_to(value, &ret)
                });
                if let Some(value) = &value {
                    if !compatible(&ret, &value.ty) {
                        self.error(
                            "SAQ1004",
                            format!(
                                "return type mismatch: expected `{}`, found `{}`",
                                ret.display(),
                                value.ty.display()
                            ),
                            *span,
                        );
                    }
                }
                if let Some(current) = &mut self.current {
                    current.saw_return = true;
                }
                TypedExpr::new(TypedExprKind::Return(value.map(Box::new)), Ty::Never, *span)
            }
            Expr::Break(value, span) => {
                if value.is_some() {
                    self.error(
                        "SAQ1014",
                        "`break` with a value is not supported yet",
                        *span,
                    );
                }
                if self.loop_depth == 0 {
                    self.error("SAQ1010", "`break` outside of a loop", *span);
                }
                TypedExpr::new(TypedExprKind::Break, Ty::Never, *span)
            }
            Expr::Continue(span) => {
                if self.loop_depth == 0 {
                    self.error("SAQ1010", "`continue` outside of a loop", *span);
                }
                TypedExpr::new(TypedExprKind::Continue, Ty::Never, *span)
            }
            Expr::Tuple(items, span) => {
                if items.is_empty() {
                    return TypedExpr::new(TypedExprKind::Unit, Ty::Unit, *span);
                }
                let expected_fields = match expected {
                    Some(Ty::Struct(name)) => self
                        .structs
                        .get(name)
                        .filter(|info| info.is_tuple)
                        .map(|info| {
                            info.fields
                                .iter()
                                .map(|field| field.ty.clone())
                                .collect::<Vec<_>>()
                        }),
                    _ => None,
                };
                let mut fields = Vec::with_capacity(items.len());
                let mut types = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    let field_expected =
                        expected_fields.as_ref().and_then(|types| types.get(index));
                    let value = self.check_expr(item, field_expected);
                    types.push(value.ty.clone());
                    fields.push((index.to_string(), value));
                }
                let name = self.tuple_struct(&types);
                TypedExpr::new(
                    TypedExprKind::StructInit {
                        name: name.clone(),
                        type_args: Vec::new(),
                        fields,
                    },
                    Ty::Struct(name),
                    *span,
                )
            }
            Expr::Paren(inner, _) => self.check_expr(inner, expected),
            Expr::Array { items, span } => {
                if items.is_empty() {
                    self.error("SAQ1014", "empty array literals cannot be inferred", *span);
                    return TypedExpr::error(*span);
                }
                let mut typed = Vec::new();
                let mut element_ty: Option<Ty> = None;
                for item in items {
                    let value = self.check_expr(item, element_ty.as_ref());
                    if let Some(expected) = &element_ty {
                        if !compatible(expected, &value.ty) {
                            self.error(
                                "SAQ1004",
                                format!(
                                    "array elements must have the same type: expected `{}`, found `{}`",
                                    expected.display(),
                                    value.ty.display()
                                ),
                                value.span,
                            );
                        }
                    } else {
                        element_ty = Some(value.ty.clone());
                    }
                    typed.push(value);
                }
                let element_ty = element_ty.unwrap_or(Ty::Error);
                TypedExpr::new(
                    TypedExprKind::Array(typed),
                    Ty::Array(Box::new(element_ty), items.len()),
                    *span,
                )
            }
            Expr::Index { base, index, span } => {
                if matches!(index.as_ref(), Expr::Range { .. }) {
                    return self.check_slice(base, index, *span);
                }
                let base = self.check_expr(base, None);
                let index = self.check_expr(index, Some(&Ty::I32));
                if !index.ty.is_integer() {
                    self.error("SAQ1004", "array index must be an integer", index.span);
                }
                let ty = if let Some((element, _)) = self.slice_element(&base.ty) {
                    element
                } else {
                    match &base.ty {
                        Ty::Array(element, _) => *element.clone(),
                        Ty::Error => Ty::Error,
                        other => {
                            self.error(
                                "SAQ1004",
                                format!("cannot index `{}`", other.display()),
                                *span,
                            );
                            Ty::Error
                        }
                    }
                };
                TypedExpr::new(
                    TypedExprKind::Index {
                        base: Box::new(base),
                        index: Box::new(index),
                    },
                    ty,
                    *span,
                )
            }
            Expr::Range {
                start,
                end,
                inclusive,
                span,
            } => {
                let (Some(start_expr), Some(end_expr)) = (start.as_deref(), end.as_deref()) else {
                    self.error("SAQ1014", "range expressions require both bounds", *span);
                    return TypedExpr::error(*span);
                };
                let start_value = self.check_expr(start_expr, None);
                let end_value = self.check_expr(end_expr, Some(&start_value.ty));
                if !start_value.ty.is_integer() || !end_value.ty.is_integer() {
                    self.error("SAQ1004", "range bounds must be integers", *span);
                    return TypedExpr::error(*span);
                }
                let element_ty = start_value.ty.clone();
                let name = self.range_struct(&element_ty);
                let fields = vec![
                    ("start".to_string(), start_value),
                    ("end".to_string(), end_value),
                    (
                        "inclusive".to_string(),
                        TypedExpr::new(TypedExprKind::Bool(*inclusive), Ty::Bool, *span),
                    ),
                ];
                TypedExpr::new(
                    TypedExprKind::StructInit {
                        name: name.clone(),
                        type_args: Vec::new(),
                        fields,
                    },
                    Ty::Struct(name),
                    *span,
                )
            }
        }
    }

    fn check_literal(&mut self, literal: &Literal, expected: Option<&Ty>) -> TypedExpr {
        match &literal.kind {
            LiteralKind::Int(raw) => {
                let Some(magnitude) = parse_int_literal_u128(raw) else {
                    self.error(
                        "SAQ1004",
                        format!("integer literal `{raw}` does not fit in 128 bits"),
                        literal.span,
                    );
                    return TypedExpr::new(TypedExprKind::Int(0), Ty::Error, literal.span);
                };
                let expected_int = expected.filter(|ty| ty.is_integer());
                let ty = match expected_int {
                    Some(ty) => {
                        if !positive_int_literal_fits(magnitude, ty) {
                            self.error(
                                "SAQ1004",
                                format!(
                                    "integer literal `{magnitude}` does not fit in `{}`",
                                    ty.display()
                                ),
                                literal.span,
                            );
                        }
                        ty.clone()
                    }
                    None => {
                        if magnitude <= i32::MAX as u128 {
                            Ty::I32
                        } else if magnitude <= i64::MAX as u128 {
                            Ty::I64
                        } else if magnitude <= i128::MAX as u128 {
                            Ty::I128
                        } else {
                            Ty::U128
                        }
                    }
                };
                TypedExpr::new(TypedExprKind::Int(magnitude as i128), ty, literal.span)
            }
            LiteralKind::Float(raw) => {
                let cleaned = raw.replace('_', "");
                let body = cleaned
                    .strip_suffix("f32")
                    .or_else(|| cleaned.strip_suffix("f64"))
                    .unwrap_or(&cleaned);
                let value = match body.parse::<f64>() {
                    Ok(value) => value,
                    Err(_) => {
                        self.error(
                            "SAQ1004",
                            format!("malformed floating-point literal `{raw}`"),
                            literal.span,
                        );
                        0.0
                    }
                };
                let ty = match expected {
                    Some(ty) if ty.is_float() => ty.clone(),
                    _ if cleaned.ends_with("f32") => Ty::F32,
                    _ => Ty::F64,
                };
                TypedExpr::new(TypedExprKind::Float(value), ty, literal.span)
            }
            LiteralKind::String(value) => {
                TypedExpr::new(TypedExprKind::Str(value.clone()), Ty::String, literal.span)
            }
            LiteralKind::Char(value) => {
                TypedExpr::new(TypedExprKind::Char(*value), Ty::Char, literal.span)
            }
            LiteralKind::Bool(value) => {
                TypedExpr::new(TypedExprKind::Bool(*value), Ty::Bool, literal.span)
            }
        }
    }

    fn check_path(&mut self, path: &Path, expected: Option<&Ty>) -> TypedExpr {
        if path.segments.len() == 1 {
            let name = &path.segments[0].name;
            if let Some(local) = self.lookup_local(name) {
                let ty = self.local_ty(local);
                return TypedExpr::new(TypedExprKind::Local(local), ty, path.span);
            }
            if let Some(value) = self.consts.get(name).cloned() {
                return value;
            }
            if let Some(signature) = self.functions.get(name).cloned() {
                if signature.variadic {
                    self.error(
                        "SAQ1014",
                        "variadic C functions cannot be used as values".to_string(),
                        path.span,
                    );
                    return TypedExpr::error(path.span);
                }
                if signature.generic_params.is_empty() {
                    self.require_unsafe(signature.is_unsafe, path.span);
                    if !signature.effects.is_empty() {
                        self.error(
                            "SAQ1038",
                            format!(
                                "effectful function `{name}` cannot be used as a first-class value; wrap it in an effect-free function"
                            ),
                            path.span,
                        );
                        return TypedExpr::error(path.span);
                    }
                    let ty = Ty::Fn {
                        params: signature.params.clone(),
                        ret: Box::new(signature.ret.clone()),
                    };
                    return TypedExpr::new(TypedExprKind::Function(name.clone()), ty, path.span);
                }
                return self.check_generic_function_value(path, name, signature, expected);
            }
            self.error("SAQ1002", format!("unknown name `{name}`"), path.span);
            return TypedExpr::error(path.span);
        }

        if path.segments.len() == 2 {
            let enum_name = &path.segments[0].name;
            let variant_name = &path.segments[1].name;
            if let Some(info) = self.enums.get(enum_name).cloned() {
                if let Some(variant) = info.variant(variant_name).cloned() {
                    if variant.fields.is_empty() {
                        let type_args = if info.generic_params.is_empty() {
                            Vec::new()
                        } else if let Some(Ty::Generic(expected_name, args)) = expected {
                            if expected_name == enum_name {
                                args.clone()
                            } else {
                                self.error(
                                    "SAQ1004",
                                    format!("cannot infer type arguments for `{enum_name}`"),
                                    path.span,
                                );
                                Vec::new()
                            }
                        } else {
                            self.error(
                                "SAQ1004",
                                format!(
                                    "cannot infer type arguments for `{enum_name}`; add a type annotation"
                                ),
                                path.span,
                            );
                            Vec::new()
                        };
                        let ty = if info.generic_params.is_empty() {
                            Ty::Enum(enum_name.clone())
                        } else {
                            Ty::Generic(enum_name.clone(), type_args.clone())
                        };
                        return TypedExpr::new(
                            TypedExprKind::EnumInit {
                                enum_name: enum_name.clone(),
                                type_args,
                                variant: variant_name.clone(),
                                fields: Vec::new(),
                            },
                            ty,
                            path.span,
                        );
                    }
                }
            }
        }

        self.error(
            "SAQ1002",
            format!("unknown value `{}`", path.as_string()),
            path.span,
        );
        TypedExpr::error(path.span)
    }

    fn check_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        span: Span,
        expected: Option<&Ty>,
    ) -> TypedExpr {
        if let Expr::Path(path) = callee {
            if path.segments.len() == 1 {
                let name = path.segments[0].name.clone();
                if let Some(info) = self.structs.get(&name).cloned() {
                    if info.is_tuple {
                        if args.len() != info.fields.len() {
                            self.error(
                                "SAQ1005",
                                format!(
                                    "tuple struct `{name}` expects {} value(s), found {}",
                                    info.fields.len(),
                                    args.len()
                                ),
                                span,
                            );
                            return TypedExpr::error(span);
                        }
                        let fields = args
                            .iter()
                            .enumerate()
                            .map(|(index, arg)| FieldInit {
                                name: Ident::new(index.to_string(), arg.span()),
                                value: arg.clone(),
                                span: arg.span(),
                            })
                            .collect::<Vec<_>>();
                        return self.check_struct_init(path, &fields, span, expected);
                    }
                }
                if name == "spawn" {
                    return self.check_spawn(args, span);
                }
                if name == "block_on" || name == "block_on_future" {
                    return self.check_block_on(args, span);
                }
                if name == "spawn_blocking" {
                    return self.check_spawn_blocking(args, span);
                }
                if name == "run_blocking" {
                    return self.check_run_blocking(args, span);
                }
                if name == "cancel" {
                    return self.check_cancel(args, span);
                }
                if name == "task_is_done" {
                    return self.check_task_is_done(args, span);
                }
                if name == "task_try_result_i32" {
                    return self.check_task_try_result_i32(args, span);
                }
                if name == "task_result_into" {
                    return self.check_task_result_into(args, span);
                }
                if name == "task_handle_u64" {
                    return self.check_task_handle_u64(args, span);
                }
                if name == "task_handle_result_into" {
                    return self.check_task_handle_result_into(args, span);
                }
                if name == "pin_as_mut" {
                    return self.check_pin_as_mut(args, span);
                }
                if name == "joinset_i32_try_sum_into" {
                    return self.check_generic_recv_into("joinset_i32_try_sum_into", args, span);
                }
                if name == "joinset_i32_try_select_into" {
                    return self.check_generic_recv_into("joinset_i32_try_select_into", args, span);
                }
                if name == "joinset_generic_select_index_done" {
                    return self.check_generic_select_index_done(args, span);
                }
                if name == "process_try_wait_into" {
                    self.require_process_effect(span);
                    return self.check_generic_recv_into("process_try_wait_into", args, span);
                }
                if name == "task_abort" {
                    return self.check_task_abort(args, span);
                }
                if name == "mpsc_send" {
                    return self.check_mpsc_send(args, span);
                }
                if name == "mpsc_send_owned" {
                    return self.check_mpsc_send_owned(args, span);
                }
                if name == "drop_glue_for" {
                    return self.check_drop_glue_for(args, span);
                }
                if name == "clone_glue_for" {
                    return self.check_clone_glue_for(args, span);
                }
                if name == "bcast_generic_send_owned" {
                    return self.check_bcast_send_owned(args, span);
                }
                if name == "watch_generic_new_owned" {
                    return self.check_watch_new_owned(args, span);
                }
                if name == "watch_generic_send_owned" {
                    return self.check_watch_send_owned(args, span);
                }
                if name == "mutex_generic_new_owned" {
                    return self.check_owned_new("mutex_generic_new_owned", args, span);
                }
                if name == "mutex_generic_set_owned" {
                    return self.check_owned_set("mutex_generic_set_owned", args, span);
                }
                if name == "rwlock_generic_new_owned" {
                    return self.check_owned_new("rwlock_generic_new_owned", args, span);
                }
                if name == "rwlock_generic_set_owned" {
                    return self.check_owned_set("rwlock_generic_set_owned", args, span);
                }
                if name == "mpsc_try_recv_into" {
                    return self.check_mpsc_try_recv_into(args, span);
                }
                if name == "bcast_generic_send" {
                    return self.check_generic_send("bcast_generic_send", args, span, Ty::I32);
                }
                if name == "bcast_generic_try_recv_into" {
                    return self.check_generic_recv_into("bcast_generic_try_recv_into", args, span);
                }
                if name == "watch_generic_new" {
                    return self.check_generic_new("watch_generic_new", args, span);
                }
                if name == "watch_generic_send" {
                    return self.check_generic_send("watch_generic_send", args, span, Ty::Unit);
                }
                if name == "watch_generic_try_recv_into" {
                    return self.check_generic_recv_into("watch_generic_try_recv_into", args, span);
                }
                if name == "mutex_generic_new" {
                    return self.check_generic_new("mutex_generic_new", args, span);
                }
                if name == "mutex_generic_get_into" {
                    return self.check_generic_recv_into("mutex_generic_get_into", args, span);
                }
                if name == "mutex_generic_set" {
                    return self.check_generic_send("mutex_generic_set", args, span, Ty::Unit);
                }
                if name == "rwlock_generic_new" {
                    return self.check_generic_new("rwlock_generic_new", args, span);
                }
                if name == "rwlock_generic_get_into" {
                    return self.check_generic_recv_into("rwlock_generic_get_into", args, span);
                }
                if name == "rwlock_generic_set" {
                    return self.check_generic_send("rwlock_generic_set", args, span, Ty::Unit);
                }
                if name == "resume" {
                    return self.check_resume(args, span);
                }
                if let Some(expr) = self.check_vec_builtin(&name, args, span, expected) {
                    return expr;
                }
                if let Some(expr) = self.check_box_builtin(&name, args, span) {
                    return expr;
                }
                if name == "timer_sleep_ms" && !self.current_is_async() {
                    self.error(
                        "SAQ1033",
                        "`timer_sleep_ms` is only allowed in async functions; it suspends the current task",
                        span,
                    );
                }
                if let Some(signature) = builtin_signature(&name) {
                    return self.check_builtin_call(name, signature, args, span);
                }
                if let Some(signature) = self.functions.get(&name).cloned() {
                    return self.check_user_call(&name, signature, &path.args, args, span);
                }
            }
            if path.segments.len() == 2 && self.effects.contains(&path.segments[0].name) {
                return self.check_effect_call(
                    &path.segments[0].name,
                    &path.segments[1].name,
                    args,
                    span,
                );
            }
            if path.segments.len() == 2 {
                let type_name = path.segments[0].name.clone();
                let method_name = path.segments[1].name.clone();
                let key = format!("{type_name}::{method_name}");
                if let Some((definition, signature)) = self.method_defs.get(&key).cloned() {
                    if !definition.params.iter().any(|param| param.is_self)
                        && signature.generic_params.is_empty()
                    {
                        return self.check_user_call(&key, signature, &path.args, args, span);
                    }
                }
                if let Some(signature) = self.external_methods.get(&key).cloned() {
                    let static_method = signature
                        .params
                        .first()
                        .is_none_or(|param| !matches!(param, Ty::Ref { .. }));
                    if static_method && signature.generic_params.is_empty() {
                        return self.check_user_call(&key, signature, &path.args, args, span);
                    }
                }
            }
            if path.segments.len() == 2 {
                let enum_name = path.segments[0].name.clone();
                let variant_name = path.segments[1].name.clone();
                if let Some(info) = self.enums.get(&enum_name).cloned() {
                    if let Some(variant) = info.variant(&variant_name).cloned() {
                        if args.len() != variant.fields.len() {
                            self.error(
                                "SAQ1005",
                                format!(
                                    "variant `{enum_name}::{variant_name}` expects {} field(s), found {}",
                                    variant.fields.len(),
                                    args.len()
                                ),
                                span,
                            );
                        }
                        let generics = self.current_generics();
                        let mut type_args: Vec<Ty> = path
                            .args
                            .iter()
                            .map(|arg| self.resolve_type(arg, &generics))
                            .collect();
                        if !info.generic_params.is_empty() && type_args.is_empty() {
                            if let Some(Ty::Generic(expected_name, expected_args)) = expected {
                                if expected_name == &enum_name {
                                    type_args = expected_args.clone();
                                }
                            }
                        }
                        let mut substitution: BTreeMap<String, Ty> = info
                            .generic_params
                            .iter()
                            .cloned()
                            .zip(type_args.iter().cloned())
                            .collect();
                        let mut checked = Vec::new();
                        for (index, arg) in args.iter().enumerate() {
                            let field_ty = variant.fields.get(index).cloned();
                            let mut value = self.check_expr(
                                arg,
                                if info.generic_params.is_empty() {
                                    field_ty.as_ref()
                                } else {
                                    None
                                },
                            );
                            if let Some(field_ty) = &field_ty {
                                if !info.generic_params.is_empty() {
                                    unify_pattern(field_ty, &value.ty, &mut substitution);
                                }
                                let expected_ty = substitute(field_ty, &substitution);
                                if matches!(value.kind, TypedExprKind::Int(_))
                                    && expected_ty.is_integer()
                                {
                                    self.retype_int_literal(&mut value, &expected_ty);
                                }
                                if matches!(value.kind, TypedExprKind::Float(_))
                                    && expected_ty.is_float()
                                {
                                    value.ty = expected_ty.clone();
                                }
                                value = self.coerce_to(value, &expected_ty);
                                if !compatible(&expected_ty, &value.ty) {
                                    self.error(
                                        "SAQ1004",
                                        format!(
                                            "variant field {} expects `{}`, found `{}`",
                                            index + 1,
                                            expected_ty.display(),
                                            value.ty.display()
                                        ),
                                        value.span,
                                    );
                                }
                            }
                            checked.push(value);
                        }
                        if !info.generic_params.is_empty() {
                            if type_args.is_empty() {
                                type_args = info
                                    .generic_params
                                    .iter()
                                    .map(|param| {
                                        substitution.get(param).cloned().unwrap_or(Ty::Error)
                                    })
                                    .collect();
                            }
                            for param in &info.generic_params {
                                if !substitution.contains_key(param) {
                                    self.error(
                                        "SAQ1004",
                                        format!(
                                            "cannot infer type parameter `{param}` for `{enum_name}::{variant_name}`"
                                        ),
                                        span,
                                    );
                                }
                            }
                            for (param, bounds) in &info.generic_bounds {
                                if let Some(concrete) = substitution.get(param) {
                                    self.check_bounds(concrete, bounds, span);
                                }
                            }
                        }
                        let ty = if info.generic_params.is_empty() {
                            Ty::Enum(enum_name.clone())
                        } else {
                            Ty::Generic(enum_name.clone(), type_args.clone())
                        };
                        return TypedExpr::new(
                            TypedExprKind::EnumInit {
                                enum_name: enum_name.clone(),
                                type_args,
                                variant: variant_name,
                                fields: checked,
                            },
                            ty,
                            span,
                        );
                    }
                }
            }
        }

        if let Expr::Field { base, field, .. } = callee {
            if let Expr::Path(path) = base.as_ref() {
                if path.segments.len() == 1 && self.effects.contains(&path.segments[0].name) {
                    return self.check_effect_call(&path.segments[0].name, &field.name, args, span);
                }
            }
            let receiver = self.check_expr(base, None);
            if (field.name == "block_on" || field.name == "block_on_future")
                && struct_name_of(&receiver.ty).as_deref() == Some("Runtime")
            {
                return self.check_block_on(args, span);
            }
            if let Ty::Ref { inner, mutable, .. } = receiver.ty.clone() {
                if let Ty::Dyn { traits, bindings } = inner.as_ref() {
                    let expanded = self.expanded_traits(traits);
                    let mut candidates: Vec<(String, FnSig)> = expanded
                        .iter()
                        .filter_map(|trait_name| {
                            self.trait_methods
                                .get(trait_name)
                                .and_then(|methods| methods.get(&field.name))
                                .cloned()
                                .map(|signature| (trait_name.clone(), signature))
                        })
                        .collect();
                    if candidates.len() > 1 {
                        self.error(
                            "SAQ1025",
                            format!(
                                "method `{}` is ambiguous across traits {}",
                                field.name,
                                traits.iter().cloned().collect::<Vec<_>>().join(" + ")
                            ),
                            span,
                        );
                    }
                    let Some((trait_name, signature)) = candidates.drain(..).next() else {
                        self.error(
                            "SAQ1002",
                            format!(
                                "trait object `dyn {}` has no method `{}`",
                                traits.iter().cloned().collect::<Vec<_>>().join(" + "),
                                field.name
                            ),
                            span,
                        );
                        return TypedExpr::error(span);
                    };
                    let mut substitution = BTreeMap::new();
                    let mut assoc_counts: BTreeMap<&str, usize> = BTreeMap::new();
                    for key in bindings.keys() {
                        if let Some((_, assoc)) = key.split_once("::") {
                            *assoc_counts.entry(assoc).or_insert(0) += 1;
                        }
                    }
                    for (key, binding) in bindings {
                        substitution.insert(key.clone(), binding.ty.clone());
                        if let Some((_, assoc)) = key.split_once("::") {
                            if assoc_counts.get(assoc).copied() == Some(1) {
                                substitution.insert(format!("Self::{assoc}"), binding.ty.clone());
                            }
                        }
                    }
                    let params: Vec<Ty> = signature
                        .params
                        .iter()
                        .map(|param| substitute(param, &substitution))
                        .collect();
                    let return_ty = substitute(&signature.ret, &substitution);
                    let method_mutable =
                        matches!(params.first(), Some(Ty::Ref { mutable: true, .. }));
                    if method_mutable && !mutable {
                        self.error(
                            "SAQ1004",
                            format!(
                                "method `{trait_name}::{}` requires `&mut self`, but the receiver is shared",
                                field.name
                            ),
                            span,
                        );
                    }
                    if args.len() + 1 != params.len() {
                        self.error(
                            "SAQ1005",
                            format!(
                                "method `{trait_name}::{}` expects {} argument(s), found {}",
                                field.name,
                                params.len().saturating_sub(1),
                                args.len()
                            ),
                            span,
                        );
                    }
                    let mut checked = Vec::new();
                    for (index, arg) in args.iter().enumerate() {
                        let expected = params.get(index + 1).cloned();
                        let mut value = self.check_expr(arg, expected.as_ref());
                        if let Some(expected) = &expected {
                            value = self.coerce_to(value, expected);
                            if !compatible(expected, &value.ty) {
                                self.error(
                                    "SAQ1004",
                                    format!(
                                        "argument {} of `{trait_name}::{}` expects `{}`, found `{}`",
                                        index + 1,
                                        field.name,
                                        expected.display(),
                                        value.ty.display()
                                    ),
                                    value.span,
                                );
                            }
                        }
                        checked.push(value);
                    }
                    self.record_effects(&signature.effects, span);
                    return TypedExpr::new(
                        TypedExprKind::DynamicCall {
                            trait_name,
                            method: field.name.clone(),
                            receiver: Box::new(receiver),
                            args: checked,
                            mutable,
                        },
                        return_ty,
                        span,
                    );
                }
            }
            if let Ty::Param(param_name) = strip_receiver(&receiver.ty).clone() {
                if let Some((bound, signature)) =
                    self.trait_method_signature(&param_name, &field.name)
                {
                    let mut substitution = BTreeMap::new();
                    substitution.insert("Self".to_string(), strip_receiver(&receiver.ty).clone());
                    let self_ty = signature.params.first().cloned().unwrap_or(Ty::Error);
                    let expected_receiver = substitute(&self_ty, &substitution);
                    let receiver = match (&expected_receiver, &receiver.ty) {
                        (Ty::Ref { mutable, .. }, Ty::Param(_)) => {
                            let op = if *mutable { UnOp::RefMut } else { UnOp::Ref };
                            let receiver_span = receiver.span;
                            let receiver_ty = Ty::Ref {
                                mutable: *mutable,
                                inner: Box::new(receiver.ty.clone()),
                            };
                            TypedExpr::new(
                                TypedExprKind::Unary {
                                    op,
                                    expr: Box::new(receiver),
                                },
                                receiver_ty,
                                receiver_span,
                            )
                        }
                        _ => receiver,
                    };
                    if !compatible(&expected_receiver, &receiver.ty) {
                        self.error(
                            "SAQ1004",
                            format!(
                                "method `{param_name}::{}` expects receiver `{}`, found `{}`",
                                field.name,
                                expected_receiver.display(),
                                receiver.ty.display()
                            ),
                            span,
                        );
                    }
                    if args.len() + 1 != signature.params.len() {
                        self.error(
                            "SAQ1005",
                            format!(
                                "method `{param_name}::{}` expects {} argument(s), found {}",
                                field.name,
                                signature.params.len().saturating_sub(1),
                                args.len()
                            ),
                            span,
                        );
                    }
                    let mut final_args = vec![receiver];
                    for (index, arg) in args.iter().enumerate() {
                        let expected = signature
                            .params
                            .get(index + 1)
                            .map(|ty| substitute(ty, &substitution));
                        let mut arg = self.check_expr(arg, expected.as_ref());
                        if let Some(expected) = &expected {
                            if matches!(arg.kind, TypedExprKind::Int(_)) && expected.is_integer() {
                                self.retype_int_literal(&mut arg, expected);
                            }
                            if matches!(arg.kind, TypedExprKind::Float(_)) && expected.is_float() {
                                arg.ty = expected.clone();
                            }
                            arg = self.coerce_to(arg, expected);
                            if !compatible(expected, &arg.ty) {
                                self.error(
                                    "SAQ1004",
                                    format!(
                                        "argument {} of `{param_name}::{}` expects `{}`, found `{}`",
                                        index + 1,
                                        field.name,
                                        expected.display(),
                                        arg.ty.display()
                                    ),
                                    arg.span,
                                );
                            }
                        }
                        final_args.push(arg);
                    }
                    self.record_effects(&signature.effects, span);
                    return TypedExpr::new(
                        TypedExprKind::Call {
                            module: String::new(),
                            function: format!("{}::{}::{}", param_name, bound, field.name),
                            args: final_args,
                            type_args: Vec::new(),
                        },
                        substitute(&signature.ret, &substitution),
                        span,
                    );
                }
            }
            let Some(struct_name) = struct_name_of(&receiver.ty) else {
                self.error(
                    "SAQ1007",
                    format!(
                        "cannot call method `{}` on `{}`",
                        field.name,
                        receiver.ty.display()
                    ),
                    span,
                );
                return TypedExpr::error(span);
            };
            let Some((key, signature)) = self.lookup_method(&receiver.ty, &field.name) else {
                self.error(
                    "SAQ1002",
                    format!("struct `{struct_name}` has no method `{}`", field.name),
                    span,
                );
                return TypedExpr::error(span);
            };
            if self.external_methods.contains_key(&key)
                && !signature.generic_params.is_empty()
                && !self.externals.generic_methods.contains_key(&key)
            {
                self.error(
                    "SAQ1014",
                    "imported generic method has no exported body",
                    span,
                );
            }
            let self_ty = signature.params.first().cloned().unwrap_or(Ty::Error);
            let is_generic = !signature.generic_params.is_empty();
            let mut substitution = BTreeMap::new();
            let receiver = match (&self_ty, &receiver.ty) {
                (Ty::Ref { mutable, .. }, Ty::Struct(_) | Ty::Generic(_, _)) => {
                    let op = if *mutable { UnOp::RefMut } else { UnOp::Ref };
                    let receiver_span = receiver.span;
                    let receiver_ty = Ty::Ref {
                        mutable: *mutable,
                        inner: Box::new(receiver.ty.clone()),
                    };
                    TypedExpr::new(
                        TypedExprKind::Unary {
                            op,
                            expr: Box::new(receiver),
                        },
                        receiver_ty,
                        receiver_span,
                    )
                }
                _ => receiver,
            };
            if is_generic {
                unify_pattern(&self_ty, &receiver.ty, &mut substitution);
            }
            let expected_receiver = substitute(&self_ty, &substitution);
            if !compatible(&expected_receiver, &receiver.ty) {
                self.error(
                    "SAQ1004",
                    format!(
                        "method `{key}` expects receiver `{}`, found `{}`",
                        expected_receiver.display(),
                        receiver.ty.display()
                    ),
                    span,
                );
            }
            if args.len() + 1 != signature.params.len() {
                self.error(
                    "SAQ1005",
                    format!(
                        "method `{key}` expects {} argument(s), found {}",
                        signature.params.len().saturating_sub(1),
                        args.len()
                    ),
                    span,
                );
            }
            let mut final_args = vec![receiver];
            for (index, arg) in args.iter().enumerate() {
                let pattern_expected = signature.params.get(index + 1).cloned();
                let substituted = pattern_expected
                    .as_ref()
                    .map(|ty| substitute(ty, &substitution));
                let expected_for_check = substituted.as_ref().filter(|ty| !ty_has_type_param(ty));
                let mut arg = self.check_expr(arg, expected_for_check);
                if is_generic {
                    if let Some(expected) = &pattern_expected {
                        unify_pattern(expected, &arg.ty, &mut substitution);
                    }
                }
                let expected = pattern_expected.map(|ty| substitute(&ty, &substitution));
                if let Some(expected) = &expected {
                    if matches!(arg.kind, TypedExprKind::Int(_)) && expected.is_integer() {
                        self.retype_int_literal(&mut arg, expected);
                    }
                    if matches!(arg.kind, TypedExprKind::Float(_)) && expected.is_float() {
                        arg.ty = expected.clone();
                    }
                    arg = self.coerce_to(arg, expected);
                    if !compatible(expected, &arg.ty) {
                        self.error(
                            "SAQ1004",
                            format!(
                                "argument {} of `{key}` expects `{}`, found `{}`",
                                index + 1,
                                expected.display(),
                                arg.ty.display()
                            ),
                            arg.span,
                        );
                    }
                }
                final_args.push(arg);
            }
            if is_generic {
                for param in &signature.generic_params {
                    if !substitution.contains_key(param) {
                        self.error(
                            "SAQ1004",
                            format!("cannot infer type parameter `{param}` for `{key}`"),
                            span,
                        );
                    }
                }
                for (param, bounds) in &signature.generic_bounds {
                    if let Some(concrete) = substitution.get(param) {
                        self.check_bounds(concrete, bounds, span);
                    }
                }
            }
            let type_args = signature
                .generic_params
                .iter()
                .map(|param| substitution.get(param).cloned().unwrap_or(Ty::Error))
                .collect();
            let ret = substitute(&signature.ret, &substitution);
            self.record_effects(&signature.effects, span);
            return TypedExpr::new(
                TypedExprKind::Call {
                    module: signature.module.clone(),
                    function: key,
                    args: final_args,
                    type_args,
                },
                ret,
                span,
            );
        }

        let callee = self.check_expr(callee, None);
        if let Ty::Struct(closure_name) = &callee.ty {
            if let Some(info) = self.closure_types.get(closure_name).cloned() {
                return self.check_closure_call(callee, info, args, span);
            }
        }
        if let Ty::Fn { params, ret } = callee.ty.clone() {
            if args.len() != params.len() {
                self.error(
                    "SAQ1005",
                    format!(
                        "expected {} argument(s), found {}",
                        params.len(),
                        args.len()
                    ),
                    span,
                );
            }
            let args: Vec<TypedExpr> = args
                .iter()
                .enumerate()
                .map(|(index, arg)| {
                    let expected = params.get(index);
                    self.check_expr(arg, expected)
                })
                .collect();
            return TypedExpr::new(
                TypedExprKind::IndirectCall {
                    callee: Box::new(callee),
                    args,
                },
                *ret,
                span,
            );
        }
        self.error("SAQ1006", "expression is not callable", span);
        TypedExpr::error(span)
    }

    fn check_contract_expr(&mut self, expr: &Expr) -> TypedExpr {
        let saved = self.checking_contract;
        self.checking_contract = true;
        let checked = self.check_expr(expr, Some(&Ty::Bool));
        self.checking_contract = saved;
        checked
    }

    fn require_unsafe(&mut self, is_unsafe: bool, span: Span) {
        if is_unsafe && self.unsafe_depth == 0 {
            self.error(
                "SAQ1036",
                "this operation requires an `unsafe` block".to_string(),
                span,
            );
        }
    }

    fn check_generic_function_value(
        &mut self,
        path: &Path,
        name: &str,
        signature: FnSig,
        expected: Option<&Ty>,
    ) -> TypedExpr {
        let span = path.span;
        self.require_unsafe(signature.is_unsafe, span);
        if signature.module != self.module_name
            && !self.externals.generic_functions.contains_key(name)
        {
            self.error(
                "SAQ1014",
                format!(
                    "generic function `{name}` from module `{}` has no exported body",
                    signature.module
                ),
                span,
            );
        }
        let generics = self.current_generics();
        let explicit: Vec<Ty> = path
            .args
            .iter()
            .map(|ty| self.resolve_type(ty, &generics))
            .collect();
        let mut substitution: BTreeMap<String, Ty> = BTreeMap::new();
        if !explicit.is_empty() {
            if explicit.len() != signature.generic_params.len() {
                self.error(
                    "SAQ1005",
                    format!(
                        "function `{name}` expects {} type argument(s), found {}",
                        signature.generic_params.len(),
                        explicit.len()
                    ),
                    span,
                );
            }
            for (param, ty) in signature.generic_params.iter().zip(&explicit) {
                substitution.insert(param.clone(), ty.clone());
            }
        } else {
            let Some(Ty::Fn { params, ret }) = expected else {
                self.error(
                    "SAQ1004",
                    format!(
                        "generic function `{name}` needs a concrete `fn(...)` type or explicit type arguments"
                    ),
                    span,
                );
                return TypedExpr::error(span);
            };
            if params.len() != signature.params.len() {
                self.error(
                    "SAQ1005",
                    format!(
                        "generic function `{name}` expects {} parameter(s), but the expected fn type has {}",
                        signature.params.len(),
                        params.len()
                    ),
                    span,
                );
            }
            for (param_ty, expected_ty) in signature.params.iter().zip(params) {
                unify_pattern(param_ty, expected_ty, &mut substitution);
            }
            unify_pattern(&signature.ret, ret, &mut substitution);
        }
        for param in &signature.generic_params {
            if !substitution.contains_key(param) {
                self.error(
                    "SAQ1004",
                    format!("cannot infer type parameter `{param}` for `{name}`"),
                    span,
                );
            }
        }
        for (param, bounds) in &signature.generic_bounds {
            if let Some(concrete) = substitution.get(param) {
                self.check_bounds(concrete, bounds, span);
            }
        }
        let type_args: Vec<Ty> = signature
            .generic_params
            .iter()
            .map(|param| substitution.get(param).cloned().unwrap_or(Ty::Error))
            .collect();
        if type_args.iter().any(ty_has_type_param) {
            self.error(
                "SAQ1004",
                format!(
                    "generic function `{name}` needs concrete type arguments; generic function values inside generic functions are not supported yet"
                ),
                span,
            );
        }
        let fn_ty = Ty::Fn {
            params: signature
                .params
                .iter()
                .map(|param| substitute(param, &substitution))
                .collect(),
            ret: Box::new(substitute(&signature.ret, &substitution)),
        };
        if let Some(expected) = expected {
            if !compatible(expected, &fn_ty) {
                self.error(
                    "SAQ1004",
                    format!(
                        "generic function `{name}` has type `{}`, not `{}`",
                        fn_ty.display(),
                        expected.display()
                    ),
                    span,
                );
            }
        }
        self.record_effects(&signature.effects, span);
        TypedExpr::new(
            TypedExprKind::GenericFunction {
                module: signature.module,
                name: name.to_string(),
                type_args,
            },
            fn_ty,
            span,
        )
    }

    fn check_user_call(
        &mut self,
        name: &str,
        signature: FnSig,
        explicit_args: &[Type],
        args: &[Expr],
        span: Span,
    ) -> TypedExpr {
        self.require_unsafe(signature.is_unsafe, span);
        if signature.variadic {
            if args.len() < signature.params.len() {
                self.error(
                    "SAQ1005",
                    format!(
                        "variadic function `{name}` expects at least {} argument(s), found {}",
                        signature.params.len(),
                        args.len()
                    ),
                    span,
                );
            }
        } else if args.len() != signature.params.len() {
            self.error(
                "SAQ1005",
                format!(
                    "function `{name}` expects {} argument(s), found {}",
                    signature.params.len(),
                    args.len()
                ),
                span,
            );
        }
        if signature.module != self.module_name
            && !signature.generic_params.is_empty()
            && !self.externals.generic_functions.contains_key(name)
        {
            self.error(
                "SAQ1014",
                format!(
                    "generic function `{name}` from module `{}` has no exported body",
                    signature.module
                ),
                span,
            );
        }

        let generics = self.current_generics();
        let mut substitution: BTreeMap<String, Ty> = BTreeMap::new();
        if !explicit_args.is_empty() {
            if explicit_args.len() != signature.generic_params.len() {
                self.error(
                    "SAQ1005",
                    format!(
                        "function `{name}` expects {} type argument(s), found {}",
                        signature.generic_params.len(),
                        explicit_args.len()
                    ),
                    span,
                );
            }
            for (param, ty) in signature.generic_params.iter().zip(explicit_args) {
                substitution.insert(param.clone(), self.resolve_type(ty, &generics));
            }
        }

        // Check arguments without expectations first, then infer generic
        // parameters from the actual argument types. A fully concrete
        // parameter type is still propagated so enum unit variants and
        // integer/float literals can use it.
        let checked_args: Vec<TypedExpr> = args
            .iter()
            .enumerate()
            .map(|(index, arg)| {
                let expected = signature
                    .params
                    .get(index)
                    .map(|param| substitute(param, &substitution))
                    .filter(|ty| !ty_has_type_param(ty));
                self.check_expr(arg, expected.as_ref())
            })
            .collect();

        if explicit_args.is_empty() {
            for (param_ty, arg) in signature.params.iter().zip(&checked_args) {
                unify_pattern(param_ty, &arg.ty, &mut substitution);
            }
            for param in &signature.generic_params {
                if !substitution.contains_key(param) {
                    self.error(
                        "SAQ1004",
                        format!("cannot infer type parameter `{param}` for `{name}`"),
                        span,
                    );
                }
            }
        }
        self.extend_assoc_substitution(&signature.generic_bounds, &mut substitution, span);

        let mut final_args = Vec::new();
        for (index, mut arg) in checked_args.into_iter().enumerate() {
            let expected = signature
                .params
                .get(index)
                .map(|ty| substitute(ty, &substitution));
            if let Some(expected) = &expected {
                // Numeric literals get the expected width when possible.
                if matches!(arg.kind, TypedExprKind::Int(_)) && expected.is_integer() {
                    self.retype_int_literal(&mut arg, expected);
                }
                if matches!(arg.kind, TypedExprKind::Float(_)) && expected.is_float() {
                    arg.ty = expected.clone();
                }
                arg = self.coerce_to(arg, expected);
                if !compatible(expected, &arg.ty) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "argument {} of `{name}` expects `{}`, found `{}`",
                            index + 1,
                            expected.display(),
                            arg.ty.display()
                        ),
                        arg.span,
                    );
                }
            }
            final_args.push(arg);
        }

        if signature.variadic && signature.module == "__c" {
            for (index, arg) in final_args.iter().enumerate().skip(signature.params.len()) {
                if !ffi_type_ok(&arg.ty) {
                    self.error(
                        "SAQ1029",
                        format!(
                            "variadic argument {} has non-C-ABI-safe type `{}`",
                            index + 1,
                            arg.ty.display()
                        ),
                        arg.span,
                    );
                }
            }
        }

        for (param, bounds) in &signature.generic_bounds {
            if let Some(concrete) = substitution.get(param) {
                self.check_bounds(concrete, bounds, span);
            }
        }
        let type_args: Vec<Ty> = signature
            .generic_params
            .iter()
            .map(|param| substitution.get(param).cloned().unwrap_or(Ty::Error))
            .collect();
        self.record_effects(&signature.effects, span);

        let ret = substitute(&signature.ret, &substitution);
        TypedExpr::new(
            TypedExprKind::Call {
                module: signature.module.clone(),
                function: name.to_string(),
                args: final_args,
                type_args,
            },
            ret,
            span,
        )
    }

    fn check_effect_call(
        &mut self,
        effect: &str,
        method: &str,
        args: &[Expr],
        span: Span,
    ) -> TypedExpr {
        let Some(signature) = self
            .effect_methods
            .get(effect)
            .and_then(|methods| methods.get(method))
            .cloned()
        else {
            self.error(
                "SAQ1002",
                format!("effect `{effect}` has no operation `{method}`"),
                span,
            );
            return TypedExpr::error(span);
        };
        if args.len() != signature.params.len() {
            self.error(
                "SAQ1005",
                format!(
                    "effect operation `{effect}::{method}` expects {} argument(s), found {}",
                    signature.params.len(),
                    args.len()
                ),
                span,
            );
        }
        let mut checked = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let expected = signature.params.get(index).cloned();
            let mut value = self.check_expr(arg, expected.as_ref());
            if let Some(expected) = &expected {
                if matches!(value.kind, TypedExprKind::Int(_)) && expected.is_integer() {
                    self.retype_int_literal(&mut value, expected);
                }
                value = self.coerce_to(value, expected);
                if !compatible(expected, &value.ty) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "argument {} of `{effect}::{method}` expects `{}`, found `{}`",
                            index + 1,
                            expected.display(),
                            value.ty.display()
                        ),
                        value.span,
                    );
                }
            }
            checked.push(value);
        }
        let effects = BTreeSet::from([effect.to_string()]);
        self.record_effects(&effects, span);
        TypedExpr::new(
            TypedExprKind::EffectCall {
                effect: effect.to_string(),
                method: method.to_string(),
                args: checked,
            },
            signature.ret,
            span,
        )
    }

    fn check_box_builtin(&mut self, name: &str, args: &[Expr], span: Span) -> Option<TypedExpr> {
        let arity = match name {
            "box_new" | "box_get" | "box_take" | "box_free" => 1,
            _ => return None,
        };
        if args.len() != arity {
            self.error(
                "SAQ1005",
                format!("`{name}` expects {arity} argument(s), found {}", args.len()),
                span,
            );
            return Some(TypedExpr::error(span));
        }
        let value = self.check_expr(&args[0], None);
        let boxed = |ty: &Ty| -> Option<Ty> {
            match ty {
                Ty::Generic(type_name, type_args) if type_name == "Box" && type_args.len() == 1 => {
                    Some(type_args[0].clone())
                }
                _ => None,
            }
        };
        let (arg_ty, result_ty) = match name {
            "box_new" => (
                value.ty.clone(),
                Ty::Generic("Box".to_string(), vec![value.ty.clone()]),
            ),
            "box_get" => match &value.ty {
                Ty::Ref { inner, .. } => match boxed(inner) {
                    Some(inner_ty) => (value.ty.clone(), inner_ty),
                    None => {
                        self.error(
                            "SAQ1004",
                            format!(
                                "`box_get` expects `&Box<T>`, found `{}`",
                                value.ty.display()
                            ),
                            value.span,
                        );
                        (value.ty.clone(), Ty::Error)
                    }
                },
                _ => {
                    self.error(
                        "SAQ1004",
                        format!(
                            "`box_get` expects `&Box<T>`, found `{}`",
                            value.ty.display()
                        ),
                        value.span,
                    );
                    (value.ty.clone(), Ty::Error)
                }
            },
            "box_take" | "box_free" => match boxed(&value.ty) {
                Some(inner_ty) => (
                    value.ty.clone(),
                    if name == "box_take" {
                        inner_ty
                    } else {
                        Ty::Unit
                    },
                ),
                None => {
                    self.error(
                        "SAQ1004",
                        format!("`{name}` expects `Box<T>`, found `{}`", value.ty.display()),
                        value.span,
                    );
                    (value.ty.clone(), Ty::Error)
                }
            },
            _ => unreachable!(),
        };
        let _ = arg_ty;
        Some(TypedExpr::new(
            TypedExprKind::Builtin {
                name: name.to_string(),
                args: vec![value],
            },
            result_ty,
            span,
        ))
    }

    fn check_vec_builtin(
        &mut self,
        name: &str,
        args: &[Expr],
        span: Span,
        expected: Option<&Ty>,
    ) -> Option<TypedExpr> {
        let arity = match name {
            "vec_new" => 0,
            "vec_len" | "vec_capacity" | "vec_pop" | "vec_clear" | "vec_free" => 1,
            "vec_get" | "vec_push" => 2,
            "vec_set" => 3,
            "vec_truncate" => 2,
            _ => return None,
        };
        if args.len() != arity {
            self.error(
                "SAQ1005",
                format!("`{name}` expects {arity} argument(s), found {}", args.len()),
                span,
            );
            return Some(TypedExpr::error(span));
        }
        if name == "vec_new" {
            let ty = match expected {
                Some(Ty::Generic(type_name, type_args))
                    if type_name == "Vec" && type_args.len() == 1 =>
                {
                    expected.cloned().unwrap_or(Ty::Error)
                }
                _ => {
                    self.error(
                        "SAQ1032",
                        "`vec_new` requires a `Vec<T>` type annotation",
                        span,
                    );
                    Ty::Error
                }
            };
            return Some(TypedExpr::new(
                TypedExprKind::Builtin {
                    name: name.to_string(),
                    args: Vec::new(),
                },
                ty,
                span,
            ));
        }
        let handle = self.check_expr(&args[0], Some(&Ty::U64));
        if !compatible(&Ty::U64, &handle.ty) {
            self.error(
                "SAQ1004",
                format!(
                    "`{name}` expects a `u64` handle, found `{}`",
                    handle.ty.display()
                ),
                handle.span,
            );
        }
        let mut typed_args = vec![handle];
        if matches!(name, "vec_get" | "vec_set" | "vec_truncate") {
            let index = self.check_expr(&args[1], Some(&Ty::I32));
            if !compatible(&Ty::I32, &index.ty) {
                self.error(
                    "SAQ1004",
                    format!(
                        "`{name}` expects an i32 index, found `{}`",
                        index.ty.display()
                    ),
                    index.span,
                );
            }
            typed_args.push(index);
        }
        if name == "vec_push" {
            typed_args.push(self.check_expr(&args[1], None));
        }
        if name == "vec_set" {
            typed_args.push(self.check_expr(&args[2], None));
        }
        let ty = match name {
            "vec_len" | "vec_capacity" => Ty::I64,
            "vec_push" | "vec_set" => Ty::Bool,
            "vec_get" | "vec_pop" => match expected {
                Some(ty) => ty.clone(),
                None => {
                    self.error(
                        "SAQ1032",
                        format!("`{name}` requires a type annotation"),
                        span,
                    );
                    Ty::Error
                }
            },
            _ => Ty::Unit,
        };
        Some(TypedExpr::new(
            TypedExprKind::Builtin {
                name: name.to_string(),
                args: typed_args,
            },
            ty,
            span,
        ))
    }

    fn check_resume(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if self.catch_handler_depth > 0 {
            if !args.is_empty() {
                self.error(
                    "SAQ1005",
                    format!("panic `resume` takes no arguments, found {}", args.len()),
                    span,
                );
            }
            self.saw_panic_resume = true;
            return TypedExpr::new(
                TypedExprKind::Resume {
                    value: Box::new(TypedExpr::new(TypedExprKind::Unit, Ty::Unit, span)),
                },
                Ty::Never,
                span,
            );
        }
        let Some(trait_name) = self.current_trait.clone() else {
            self.error(
                "SAQ1028",
                "`resume` is only valid inside an effect handler method",
                span,
            );
            return TypedExpr::error(span);
        };
        if !self.effects.contains(&trait_name) {
            self.error(
                "SAQ1028",
                "`resume` is only valid inside an effect handler method",
                span,
            );
            return TypedExpr::error(span);
        }
        let result_ty = self.current_ret();
        if !multi_shot_value_ty(&result_ty) {
            self.error(
                "SAQ1028",
                format!(
                    "multi-shot `resume` does not support `{}` results yet",
                    result_ty.display()
                ),
                span,
            );
        }
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`resume` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let mut value = self.check_expr(&args[0], Some(&result_ty));
        value = self.coerce_to(value, &result_ty);
        if !compatible(&result_ty, &value.ty) {
            self.error(
                "SAQ1004",
                format!(
                    "`resume` expects `{}`, found `{}`",
                    result_ty.display(),
                    value.ty.display()
                ),
                value.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Resume {
                value: Box::new(value),
            },
            result_ty,
            span,
        )
    }

    fn check_async_block(&mut self, block: &Block, span: Span) -> TypedExpr {
        let generic_params = self
            .current
            .as_ref()
            .map(|current| current.generic_params.clone())
            .unwrap_or_default();
        if !generic_params.is_empty() {
            self.error(
                "SAQ1027",
                "async blocks inside generic functions are not supported yet".to_string(),
                span,
            );
            return TypedExpr::error(span);
        }
        let name = format!("__saq_async_block_{}", span.start);
        let snapshot_len = self.locals.len();
        let saved_current = self.current.clone();
        let saved_handled = std::mem::take(&mut self.handled_effects);
        let saved_process_reported = self.process_effect_reported;
        let ambient_process = saved_current
            .as_ref()
            .is_some_and(|current| current.declared_effects.contains("Process"));
        let mut declared_effects = BTreeSet::new();
        if ambient_process {
            declared_effects.insert("Process".to_string());
        }
        self.current = Some(CurrentFn {
            ret: Ty::Param("__async_block_return".to_string()),
            declared_effects,
            inferred_effects: BTreeSet::new(),
            is_public: false,
            is_async: true,
            generic_params: Vec::new(),
            generic_bounds: BTreeMap::new(),
            saw_return: false,
            infer_return: true,
            inferred_return: None,
        });
        self.process_effect_reported = false;
        let checked = self.check_block(block, None);
        let (synthetic_effects, inferred_return, saw_return) = self
            .current
            .as_ref()
            .map(|current| {
                (
                    current.inferred_effects.clone(),
                    current.inferred_return.clone(),
                    current.saw_return,
                )
            })
            .unwrap_or((BTreeSet::new(), None, false));
        self.current = saved_current;
        self.handled_effects = saved_handled;
        self.process_effect_reported = saved_process_reported;

        let mut used = BTreeSet::new();
        collect_typed_block_locals(&checked, &mut used);
        let capture_ids: Vec<LocalId> = used
            .into_iter()
            .filter(|id| (id.0 as usize) < snapshot_len)
            .collect();
        let capture_locals: Vec<LocalInfo> = capture_ids
            .iter()
            .map(|id| self.locals[id.0 as usize].clone())
            .collect();
        let capture_count = capture_locals.len();
        let mut mapping = BTreeMap::new();
        let mut locals = Vec::with_capacity(capture_count + self.locals.len() - snapshot_len);
        for (index, local) in capture_locals.iter().enumerate() {
            let new_id = LocalId(index as u32);
            mapping.insert(local.id, new_id);
            locals.push(LocalInfo {
                id: new_id,
                name: local.name.clone(),
                ty: local.ty.clone(),
                mutable: local.mutable,
            });
        }
        for (offset, local) in self.locals.iter().skip(snapshot_len).enumerate() {
            let new_id = LocalId((capture_count + offset) as u32);
            mapping.insert(local.id, new_id);
            locals.push(LocalInfo {
                id: new_id,
                name: local.name.clone(),
                ty: local.ty.clone(),
                mutable: local.mutable,
            });
        }
        let mut body = checked;
        remap_typed_block(&mut body, &mapping);
        let mut ret = body.ty.clone();
        if saw_return {
            ret = inferred_return.unwrap_or(Ty::Unit);
            if ret != Ty::Unit && !matches!(body.ty, Ty::Never) && !compatible(&ret, &body.ty) {
                self.error(
                    "SAQ1004",
                    format!(
                        "async block can fall through without returning `{}`",
                        ret.display()
                    ),
                    span,
                );
            }
        }
        let args: Vec<TypedExpr> = capture_locals
            .iter()
            .map(|local| TypedExpr::new(TypedExprKind::Local(local.id), local.ty.clone(), span))
            .collect();
        let params: Vec<TypedParam> = capture_locals
            .iter()
            .map(|local| TypedParam {
                name: local.name.clone(),
                ty: local.ty.clone(),
                lifetime: None,
            })
            .collect();
        let function = TypedFunction {
            module: self.module_name.clone(),
            name: name.clone(),
            params,
            ret: ret.clone(),
            return_lifetime: None,
            lifetime_bounds: BTreeMap::new(),
            effects: synthetic_effects.clone(),
            generic_params: Vec::new(),
            generic_bounds: BTreeMap::new(),
            is_async: true,
            is_unsafe: false,
            is_ffi_export: false,
            ffi_contract: None,
            plugin: None,
            is_public: false,
            locals,
            body,
            requires: Vec::new(),
            ensures: Vec::new(),
            contract_result: None,
            span,
        };
        self.pending_async_fns.push(function);
        self.async_block_effects
            .insert(name.clone(), synthetic_effects.clone());
        self.record_effects(&synthetic_effects, span);
        TypedExpr::new(
            TypedExprKind::Call {
                module: self.module_name.clone(),
                function: name,
                args,
                type_args: Vec::new(),
            },
            ret,
            span,
        )
    }

    fn check_closure(
        &mut self,
        params: &[ClosureParam],
        ret_ast: Option<&Type>,
        body: &Expr,
        span: Span,
        expected: Option<&Ty>,
    ) -> TypedExpr {
        let generics = self.current_generics();
        let expected_fn = match expected {
            Some(Ty::Fn { params, ret }) => Some((params.clone(), (**ret).clone())),
            _ => None,
        };
        let mut param_tys = Vec::with_capacity(params.len());
        for (index, param) in params.iter().enumerate() {
            let annotated = param.ty.as_ref().map(|ty| self.resolve_type(ty, &generics));
            let from_expected = expected_fn
                .as_ref()
                .and_then(|(params, _)| params.get(index).cloned());
            let ty = match (annotated, from_expected) {
                (Some(annotated), Some(expected)) => {
                    if annotated != expected
                        && !matches!(annotated, Ty::Error)
                        && !matches!(expected, Ty::Error)
                    {
                        self.error(
                            "SAQ1004",
                            format!(
                                "closure parameter `{}` expects `{}`, found `{}`",
                                param.name.name,
                                expected.display(),
                                annotated.display()
                            ),
                            span,
                        );
                    }
                    annotated
                }
                (Some(annotated), None) => annotated,
                (None, Some(expected)) => expected,
                (None, None) => {
                    self.error(
                        "SAQ1004",
                        format!(
                            "closure parameter `{}` needs a type annotation or an expected fn type",
                            param.name.name
                        ),
                        span,
                    );
                    Ty::Error
                }
            };
            param_tys.push(ty);
        }
        if let Some((expected_params, _)) = &expected_fn {
            if expected_params.len() != params.len() {
                self.error(
                    "SAQ1005",
                    format!(
                        "closure expects {} parameter(s), but the expected fn type has {}",
                        params.len(),
                        expected_params.len()
                    ),
                    span,
                );
            }
        }
        let ret = match (
            ret_ast.map(|ty| self.resolve_type(ty, &generics)),
            expected_fn.as_ref().map(|(_, ret)| ret.clone()),
        ) {
            (Some(annotated), Some(expected)) => {
                if annotated != expected
                    && !matches!(annotated, Ty::Error)
                    && !matches!(expected, Ty::Error)
                {
                    self.error(
                        "SAQ1004",
                        format!(
                            "closure return type expects `{}`, found `{}`",
                            expected.display(),
                            annotated.display()
                        ),
                        span,
                    );
                }
                annotated
            }
            (Some(annotated), None) => annotated,
            (None, Some(expected)) => expected,
            (None, None) => {
                self.error(
                    "SAQ1004",
                    "closure return type needs an annotation or an expected fn type",
                    span,
                );
                Ty::Error
            }
        };

        let name = format!("__saq_closure_{}", span.start);
        let function_name = format!("{name}_call");
        let snapshot_len = self.locals.len();
        let saved_current = self.current.clone();
        let saved_handled = std::mem::take(&mut self.handled_effects);
        let saved_process_reported = self.process_effect_reported;
        let ambient_process = saved_current
            .as_ref()
            .is_some_and(|current| current.declared_effects.contains("Process"));
        let mut declared_effects = BTreeSet::new();
        if ambient_process {
            declared_effects.insert("Process".to_string());
        }
        self.current = Some(CurrentFn {
            ret: ret.clone(),
            declared_effects,
            inferred_effects: BTreeSet::new(),
            is_public: false,
            is_async: false,
            generic_params: Vec::new(),
            generic_bounds: BTreeMap::new(),
            saw_return: false,
            infer_return: false,
            inferred_return: None,
        });
        self.process_effect_reported = false;
        self.scopes.push(BTreeMap::new());
        for (param, ty) in params.iter().zip(&param_tys) {
            self.add_local(&param.name.name, ty.clone(), false);
        }
        let mut body_block = match body {
            Expr::Block(block) => self.check_block(block, Some(&ret)),
            other => {
                let expression = self.check_expr(other, Some(&ret));
                let ty = expression.ty.clone();
                TypedBlock {
                    stmts: Vec::new(),
                    tail: Some(Box::new(expression)),
                    ty,
                    span,
                }
            }
        };
        if let Some(tail) = body_block.tail.take() {
            let coerced = self.coerce_to(*tail, &ret);
            body_block.ty = coerced.ty.clone();
            body_block.tail = Some(Box::new(coerced));
        }
        let synthetic_effects = self
            .current
            .as_ref()
            .map(|current| {
                current
                    .declared_effects
                    .union(&current.inferred_effects)
                    .cloned()
                    .collect::<BTreeSet<String>>()
            })
            .unwrap_or_default();
        self.current = saved_current;
        self.handled_effects = saved_handled;
        self.process_effect_reported = saved_process_reported;
        self.scopes.pop();

        let mut used = BTreeSet::new();
        collect_typed_block_locals(&body_block, &mut used);
        let capture_ids: Vec<LocalId> = used
            .into_iter()
            .filter(|id| (id.0 as usize) < snapshot_len)
            .collect();
        let capture_locals: Vec<LocalInfo> = capture_ids
            .iter()
            .map(|id| self.locals[id.0 as usize].clone())
            .collect();
        let capture_count = capture_locals.len();
        let mut mapping = BTreeMap::new();
        let mut locals = Vec::new();
        for (index, local) in capture_locals.iter().enumerate() {
            let new_id = LocalId(index as u32);
            mapping.insert(local.id, new_id);
            locals.push(LocalInfo {
                id: new_id,
                name: local.name.clone(),
                ty: local.ty.clone(),
                mutable: local.mutable,
            });
        }
        for (offset, local) in self.locals.iter().skip(snapshot_len).enumerate() {
            let new_id = LocalId((capture_count + offset) as u32);
            mapping.insert(local.id, new_id);
            locals.push(LocalInfo {
                id: new_id,
                name: local.name.clone(),
                ty: local.ty.clone(),
                mutable: local.mutable,
            });
        }
        remap_typed_block(&mut body_block, &mapping);
        let mut typed_params: Vec<TypedParam> = capture_locals
            .iter()
            .map(|local| TypedParam {
                name: local.name.clone(),
                ty: local.ty.clone(),
                lifetime: None,
            })
            .collect();
        for (param, ty) in params.iter().zip(&param_tys) {
            typed_params.push(TypedParam {
                name: param.name.name.clone(),
                ty: ty.clone(),
                lifetime: None,
            });
        }
        let function = TypedFunction {
            module: self.module_name.clone(),
            name: function_name.clone(),
            params: typed_params,
            ret: ret.clone(),
            return_lifetime: None,
            lifetime_bounds: BTreeMap::new(),
            effects: synthetic_effects.clone(),
            generic_params: Vec::new(),
            generic_bounds: BTreeMap::new(),
            is_async: false,
            is_unsafe: false,
            is_ffi_export: false,
            ffi_contract: None,
            plugin: None,
            is_public: false,
            locals,
            body: body_block,
            requires: Vec::new(),
            ensures: Vec::new(),
            contract_result: None,
            span,
        };
        self.pending_async_fns.push(function);
        self.locals.truncate(snapshot_len);
        self.record_effects(&synthetic_effects, span);

        if capture_count == 0 {
            if expected_fn.is_some() {
                return TypedExpr::new(
                    TypedExprKind::Function(function_name),
                    Ty::Fn {
                        params: param_tys,
                        ret: Box::new(ret),
                    },
                    span,
                );
            }
        } else if expected_fn.is_some() {
            self.error(
                "SAQ1004",
                "capturing closures cannot be used where `fn(...)` is expected; bind the closure with `let` and call it directly",
                span,
            );
        }

        let code_ty = Ty::Fn {
            params: capture_locals
                .iter()
                .map(|local| local.ty.clone())
                .chain(param_tys.iter().cloned())
                .collect(),
            ret: Box::new(ret.clone()),
        };
        let mut fields = vec![FieldInfo {
            name: "code".to_string(),
            ty: code_ty.clone(),
            index: 0,
            public: false,
        }];
        let mut init_fields = vec![(
            "code".to_string(),
            TypedExpr::new(TypedExprKind::Function(function_name), code_ty, span),
        )];
        let mut captures = Vec::new();
        for (index, local) in capture_locals.iter().enumerate() {
            let name = format!("cap{index}");
            fields.push(FieldInfo {
                name: name.clone(),
                ty: local.ty.clone(),
                index: index + 1,
                public: false,
            });
            init_fields.push((
                name.clone(),
                TypedExpr::new(TypedExprKind::Local(local.id), local.ty.clone(), span),
            ));
            captures.push((name, local.ty.clone(), index + 1));
        }
        self.structs.insert(
            name.clone(),
            StructInfo {
                name: name.clone(),
                module: self.module_name.clone(),
                layout: StructLayout::Default,
                lifetime_params: Vec::new(),
                fields,
                generic_params: Vec::new(),
                generic_bounds: BTreeMap::new(),
                invariants: Vec::new(),
                invariant_self: None,
                is_tuple: false,
                non_copy: false,
                is_public: false,
            },
        );
        self.closure_types.insert(
            name.clone(),
            ClosureInfo {
                captures,
                params: param_tys,
                ret: ret.clone(),
            },
        );
        TypedExpr::new(
            TypedExprKind::StructInit {
                name: name.clone(),
                type_args: Vec::new(),
                fields: init_fields,
            },
            Ty::Struct(name),
            span,
        )
    }

    fn check_closure_call(
        &mut self,
        callee: TypedExpr,
        info: ClosureInfo,
        args: &[Expr],
        span: Span,
    ) -> TypedExpr {
        if args.len() != info.params.len() {
            self.error(
                "SAQ1005",
                format!(
                    "closure expects {} argument(s), found {}",
                    info.params.len(),
                    args.len()
                ),
                span,
            );
        }
        let mut checked_args = Vec::new();
        for (index, arg) in args.iter().enumerate() {
            let expected = info.params.get(index);
            let mut value = self.check_expr(arg, expected);
            if let Some(expected) = expected {
                if matches!(value.kind, TypedExprKind::Int(_)) && expected.is_integer() {
                    self.retype_int_literal(&mut value, expected);
                }
                if matches!(value.kind, TypedExprKind::Float(_)) && expected.is_float() {
                    value.ty = expected.clone();
                }
                value = self.coerce_to(value, expected);
                if !compatible(expected, &value.ty) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "closure argument {} expects `{}`, found `{}`",
                            index + 1,
                            expected.display(),
                            value.ty.display()
                        ),
                        value.span,
                    );
                }
            }
            checked_args.push(value);
        }
        let Ty::Struct(closure_name) = callee.ty.clone() else {
            return TypedExpr::error(span);
        };
        let temp = self.add_local(
            &format!("__saq_closure_value_{}", span.start),
            Ty::Struct(closure_name),
            false,
        );
        let temp_expr = TypedExpr::new(TypedExprKind::Local(temp), callee.ty.clone(), span);
        let code_ty = Ty::Fn {
            params: info
                .captures
                .iter()
                .map(|(_, ty, _)| ty.clone())
                .chain(info.params.iter().cloned())
                .collect(),
            ret: Box::new(info.ret.clone()),
        };
        let code = TypedExpr::new(
            TypedExprKind::Field {
                base: Box::new(temp_expr.clone()),
                field: "code".to_string(),
                index: 0,
            },
            code_ty,
            span,
        );
        let mut call_args = Vec::new();
        for (field, ty, index) in &info.captures {
            call_args.push(TypedExpr::new(
                TypedExprKind::Field {
                    base: Box::new(temp_expr.clone()),
                    field: field.clone(),
                    index: *index,
                },
                ty.clone(),
                span,
            ));
        }
        call_args.extend(checked_args);
        let call = TypedExpr::new(
            TypedExprKind::IndirectCall {
                callee: Box::new(code),
                args: call_args,
            },
            info.ret.clone(),
            span,
        );
        let block = TypedBlock {
            stmts: vec![TypedStmt::Let {
                local: temp,
                init: Some(callee),
                span,
            }],
            tail: Some(Box::new(call)),
            ty: info.ret.clone(),
            span,
        };
        TypedExpr::new(TypedExprKind::Block(block), info.ret, span)
    }

    fn typed_call_is_async(&self, call: &TypedExpr) -> bool {
        let TypedExprKind::Call { function, .. } = &call.kind else {
            return false;
        };
        if let Some(signature) = self.functions.get(function) {
            return signature.is_async;
        }
        if let Some((definition, _)) = self.method_defs.get(function) {
            return definition.is_async;
        }
        if let Some(definition) = self.fn_defs.get(function) {
            return definition.is_async;
        }
        if let Some(signature) = self.externals.functions.get(function) {
            return signature.is_async;
        }
        if let Some(signature) = self.externals.methods.get(function) {
            return signature.is_async;
        }
        if let Some(function) = self.externals.generic_functions.get(function) {
            return function.is_async;
        }
        if let Some(function) = self.externals.generic_methods.get(function) {
            return function.is_async;
        }
        false
    }

    fn check_pin_as_mut(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`pin_as_mut` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let arg = self.check_expr(&args[0], None);
        let inner = match &arg.ty {
            Ty::Ref {
                mutable: true,
                inner,
            } => inner.as_ref().clone(),
            _ => {
                self.error(
                    "SAQ1004",
                    "`pin_as_mut` requires `&mut Pin<T>`".to_string(),
                    args[0].span(),
                );
                return TypedExpr::error(span);
            }
        };
        let output = match &inner {
            Ty::Generic(name, args) if name == "Pin" && args.len() == 1 => args[0].clone(),
            _ => {
                self.error(
                    "SAQ1004",
                    "`pin_as_mut` requires `&mut Pin<T>`".to_string(),
                    args[0].span(),
                );
                return TypedExpr::error(span);
            }
        };
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "pin_as_mut".to_string(),
                args: vec![arg],
            },
            Ty::Ref {
                mutable: true,
                inner: Box::new(output),
            },
            span,
        )
    }

    fn check_spawn(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`spawn` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let (call, effects, is_async) = match &args[0] {
            Expr::AsyncBlock { block, span } => {
                let call = self.check_async_block(block, *span);
                let effects = self
                    .async_block_effects
                    .get(&format!("__saq_async_block_{}", span.start))
                    .cloned()
                    .unwrap_or_default();
                (call, Some(effects), true)
            }
            Expr::Call { .. } => {
                let call = self.check_expr(&args[0], None);
                let is_async = self.typed_call_is_async(&call);
                let effects = match &args[0] {
                    Expr::Call {
                        callee: boxed_callee,
                        ..
                    } => match boxed_callee.as_ref() {
                        Expr::Path(path) => self
                            .functions
                            .get(&path.segments[0].name)
                            .map(|signature| signature.effects.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                (call, effects, is_async)
            }
            _ => {
                self.error(
                    "SAQ1027",
                    "`spawn` requires a direct async function call",
                    args[0].span(),
                );
                return TypedExpr::error(span);
            }
        };
        if !is_async {
            self.error(
                "SAQ1027",
                "`spawn` requires a direct call to an async function",
                args[0].span(),
            );
        } else if let Some(effects) = effects {
            // `Process` is an ambient capability inherited by the task's
            // captured process scope; other effects must be handled inside.
            if effects.iter().any(|effect| effect != "Process") {
                self.error(
                    "SAQ1027",
                    "spawned tasks must handle their effects inside the task",
                    args[0].span(),
                );
            }
        }
        if let TypedExprKind::Call { function, args, .. } = &call.kind {
            // Method calls carry an implicit receiver as the first argument.
            // The receiver is borrowed for the duration of the async method
            // call and is covered by the method's own borrow checking; it is
            // not a user-supplied movable task parameter.
            let skip_receiver = function.contains("::");
            for (index, arg) in args.iter().enumerate() {
                if skip_receiver && index == 0 {
                    continue;
                }
                if !self.is_send(&arg.ty) {
                    self.error(
                        "SAQ1034",
                        format!(
                            "spawned task argument of type `{}` is not `Send`",
                            arg.ty.display()
                        ),
                        arg.span,
                    );
                }
            }
        }
        let result_ty = call.ty.clone();
        TypedExpr::new(
            TypedExprKind::SpawnTask {
                call: Box::new(call),
                result_ty: result_ty.clone(),
            },
            Ty::Task(Box::new(result_ty)),
            span,
        )
    }

    fn check_cancel(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`cancel` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let task = self.check_expr(&args[0], None);
        if !matches!(task.ty, Ty::Task(_)) {
            self.error(
                "SAQ1027",
                format!("`cancel` expects `Task<T>`, found `{}`", task.ty.display()),
                args[0].span(),
            );
        }
        TypedExpr::new(
            TypedExprKind::CancelTask {
                task: Box::new(task),
            },
            Ty::Unit,
            span,
        )
    }

    fn check_task_is_done(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`task_is_done` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        if !matches!(value.ty, Ty::Task(_)) {
            self.error(
                "SAQ1027",
                format!(
                    "`task_is_done` expects `Task<T>`, found `{}`",
                    value.ty.display()
                ),
                value.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "task_is_done".to_string(),
                args: vec![value],
            },
            Ty::Bool,
            span,
        )
    }

    fn check_task_try_result_i32(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!(
                    "`task_try_result_i32` expects 1 argument, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        let is_task = matches!(value.ty, Ty::Task(_))
            || matches!(&value.ty, Ty::Ref { inner, .. } if matches!(inner.as_ref(), Ty::Task(_)));
        if !is_task {
            self.error(
                "SAQ1027",
                format!(
                    "`task_try_result_i32` expects `Task<T>` or `&Task<T>`, found `{}`",
                    value.ty.display()
                ),
                value.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "task_try_result_i32".to_string(),
                args: vec![value],
            },
            Ty::I64,
            span,
        )
    }

    fn check_task_result_into(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 2 {
            self.error(
                "SAQ1005",
                format!(
                    "`task_result_into` expects 2 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        let is_task = matches!(value.ty, Ty::Task(_))
            || matches!(&value.ty, Ty::Ref { inner, .. } if matches!(inner.as_ref(), Ty::Task(_)));
        if !is_task {
            self.error(
                "SAQ1027",
                format!(
                    "`task_result_into` expects `Task<T>` or `&Task<T>`, found `{}`",
                    value.ty.display()
                ),
                value.span,
            );
        }
        let out = self.check_expr(&args[1], None);
        if !matches!(&out.ty, Ty::Ref { mutable: true, .. }) {
            self.error(
                "SAQ1027",
                format!(
                    "`task_result_into` expects `&mut T`, found `{}`",
                    out.ty.display()
                ),
                out.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "task_result_into".to_string(),
                args: vec![value, out],
            },
            Ty::Unit,
            span,
        )
    }

    fn check_task_handle_u64(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`task_handle_u64` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        let is_task = matches!(value.ty, Ty::Task(_))
            || matches!(&value.ty, Ty::Ref { inner, .. } if matches!(inner.as_ref(), Ty::Task(_)));
        if !is_task {
            self.error(
                "SAQ1027",
                format!(
                    "`task_handle_u64` expects `Task<T>` or `&Task<T>`, found `{}`",
                    value.ty.display()
                ),
                value.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "task_handle_u64".to_string(),
                args: vec![value],
            },
            Ty::U64,
            span,
        )
    }

    fn check_task_handle_result_into(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 2 {
            self.error(
                "SAQ1005",
                format!(
                    "`task_handle_result_into` expects 2 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let handle = self.check_expr(&args[0], Some(&Ty::U64));
        let out = self.check_expr(&args[1], None);
        if !matches!(&out.ty, Ty::Ref { mutable: true, .. }) {
            self.error(
                "SAQ1027",
                format!(
                    "`task_handle_result_into` expects `&mut T`, found `{}`",
                    out.ty.display()
                ),
                out.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "task_handle_result_into".to_string(),
                args: vec![handle, out],
            },
            Ty::Unit,
            span,
        )
    }

    fn check_task_abort(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`task_abort` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        let is_task = matches!(value.ty, Ty::Task(_))
            || matches!(&value.ty, Ty::Ref { inner, .. } if matches!(inner.as_ref(), Ty::Task(_)));
        if !is_task {
            self.error(
                "SAQ1027",
                format!(
                    "`task_abort` expects `Task<T>` or `&Task<T>`, found `{}`",
                    value.ty.display()
                ),
                value.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "task_abort".to_string(),
                args: vec![value],
            },
            Ty::Unit,
            span,
        )
    }

    fn check_mpsc_send(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 2 {
            self.error(
                "SAQ1005",
                format!("`mpsc_send` expects 2 arguments, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let value = self.check_expr(&args[1], None);
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "mpsc_send".to_string(),
                args: vec![channel, value],
            },
            Ty::I32,
            span,
        )
    }

    fn check_mpsc_send_owned(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 3 {
            self.error(
                "SAQ1005",
                format!(
                    "`mpsc_send_owned` expects 3 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let value = self.check_expr(&args[1], None);
        let drop_glue = self.check_expr(&args[2], Some(&Ty::U64));
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "mpsc_send_owned".to_string(),
                args: vec![channel, value, drop_glue],
            },
            Ty::I32,
            span,
        )
    }

    fn check_drop_glue_for(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`drop_glue_for` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "drop_glue_for".to_string(),
                args: vec![value],
            },
            Ty::U64,
            span,
        )
    }

    fn check_clone_glue_for(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`clone_glue_for` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "clone_glue_for".to_string(),
                args: vec![value],
            },
            Ty::U64,
            span,
        )
    }

    fn check_bcast_send_owned(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 4 {
            self.error(
                "SAQ1005",
                format!(
                    "`bcast_generic_send_owned` expects 4 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let value = self.check_expr(&args[1], None);
        let drop_glue = self.check_expr(&args[2], Some(&Ty::U64));
        let clone_glue = self.check_expr(&args[3], Some(&Ty::U64));
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "bcast_generic_send_owned".to_string(),
                args: vec![channel, value, drop_glue, clone_glue],
            },
            Ty::I32,
            span,
        )
    }

    fn check_watch_new_owned(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 3 {
            self.error(
                "SAQ1005",
                format!(
                    "`watch_generic_new_owned` expects 3 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        let drop_glue = self.check_expr(&args[1], Some(&Ty::U64));
        let clone_glue = self.check_expr(&args[2], Some(&Ty::U64));
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "watch_generic_new_owned".to_string(),
                args: vec![value, drop_glue, clone_glue],
            },
            Ty::U64,
            span,
        )
    }

    fn check_watch_send_owned(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 4 {
            self.error(
                "SAQ1005",
                format!(
                    "`watch_generic_send_owned` expects 4 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let value = self.check_expr(&args[1], None);
        let drop_glue = self.check_expr(&args[2], Some(&Ty::U64));
        let clone_glue = self.check_expr(&args[3], Some(&Ty::U64));
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "watch_generic_send_owned".to_string(),
                args: vec![channel, value, drop_glue, clone_glue],
            },
            Ty::Unit,
            span,
        )
    }

    fn check_owned_new(&mut self, name: &str, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 3 {
            self.error(
                "SAQ1005",
                format!("`{name}` expects 3 arguments, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        let drop_glue = self.check_expr(&args[1], Some(&Ty::U64));
        let clone_glue = self.check_expr(&args[2], Some(&Ty::U64));
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: name.to_string(),
                args: vec![value, drop_glue, clone_glue],
            },
            Ty::U64,
            span,
        )
    }

    fn check_owned_set(&mut self, name: &str, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 3 {
            self.error(
                "SAQ1005",
                format!("`{name}` expects 3 arguments, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let value = self.check_expr(&args[1], None);
        let drop_glue = self.check_expr(&args[2], Some(&Ty::U64));
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: name.to_string(),
                args: vec![channel, value, drop_glue],
            },
            Ty::Unit,
            span,
        )
    }

    fn check_mpsc_try_recv_into(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 2 {
            self.error(
                "SAQ1005",
                format!(
                    "`mpsc_try_recv_into` expects 2 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let out = self.check_expr(&args[1], None);
        if !matches!(&out.ty, Ty::Ref { mutable: true, .. }) {
            self.error(
                "SAQ1027",
                format!(
                    "`mpsc_try_recv_into` expects `&mut T`, found `{}`",
                    out.ty.display()
                ),
                out.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "mpsc_try_recv_into".to_string(),
                args: vec![channel, out],
            },
            Ty::I32,
            span,
        )
    }

    fn check_generic_send(&mut self, name: &str, args: &[Expr], span: Span, ret: Ty) -> TypedExpr {
        if args.len() != 2 {
            self.error(
                "SAQ1005",
                format!("`{name}` expects 2 arguments, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let value = self.check_expr(&args[1], None);
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: name.to_string(),
                args: vec![channel, value],
            },
            ret,
            span,
        )
    }

    fn check_generic_select_index_done(&mut self, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 2 {
            self.error(
                "SAQ1005",
                format!(
                    "`joinset_generic_select_index_done` expects 2 arguments, found {}",
                    args.len()
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let set = self.check_expr(&args[0], Some(&Ty::U64));
        let out = self.check_expr(&args[1], None);
        if !matches!(&out.ty, Ty::Ref { mutable: true, .. }) {
            self.error(
                "SAQ1028",
                "`joinset_generic_select_index_done` requires a mutable index reference"
                    .to_string(),
                args[1].span(),
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: "joinset_generic_select_index_done".to_string(),
                args: vec![set, out],
            },
            Ty::U64,
            span,
        )
    }

    fn check_generic_recv_into(&mut self, name: &str, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 2 {
            self.error(
                "SAQ1005",
                format!("`{name}` expects 2 arguments, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let channel = self.check_expr(&args[0], Some(&Ty::U64));
        let out = self.check_expr(&args[1], None);
        if !matches!(&out.ty, Ty::Ref { mutable: true, .. }) {
            self.error(
                "SAQ1027",
                format!("`{name}` expects `&mut T`, found `{}`", out.ty.display()),
                out.span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: name.to_string(),
                args: vec![channel, out],
            },
            Ty::I32,
            span,
        )
    }

    fn check_generic_new(&mut self, name: &str, args: &[Expr], span: Span) -> TypedExpr {
        if args.len() != 1 {
            self.error(
                "SAQ1005",
                format!("`{name}` expects 1 argument, found {}", args.len()),
                span,
            );
            return TypedExpr::error(span);
        }
        let value = self.check_expr(&args[0], None);
        TypedExpr::new(
            TypedExprKind::Builtin {
                name: name.to_string(),
                args: vec![value],
            },
            Ty::U64,
            span,
        )
    }

    fn check_builtin_call(
        &mut self,
        name: String,
        signature: FnSig,
        args: &[Expr],
        span: Span,
    ) -> TypedExpr {
        if matches!(
            name.as_str(),
            "alloc"
                | "dealloc"
                | "realloc"
                | "ptr_load_i32"
                | "ptr_store_i32"
                | "ptr_load_i32_at"
                | "ptr_store_i32_at"
                | "ptr_load_i64"
                | "ptr_store_i64"
                | "ptr_load_u8"
                | "ptr_store_u8"
                | "string_free"
                | "string_free_ref"
        ) {
            self.require_unsafe(true, span);
        }
        if name.starts_with("process_") {
            self.require_process_effect(span);
        }
        if args.len() != signature.params.len() {
            self.error(
                "SAQ1005",
                format!(
                    "builtin `{name}` expects {} argument(s), found {}",
                    signature.params.len(),
                    args.len()
                ),
                span,
            );
        }
        let args: Vec<TypedExpr> = args
            .iter()
            .enumerate()
            .map(|(index, arg)| {
                let expected = signature.params.get(index);
                self.check_expr(arg, expected)
            })
            .collect();
        TypedExpr::new(TypedExprKind::Builtin { name, args }, signature.ret, span)
    }

    fn check_binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr, span: Span) -> TypedExpr {
        let mut lhs = self.check_expr(lhs, None);
        let mut rhs = self.check_expr(rhs, None);

        if matches!(lhs.kind, TypedExprKind::Int(_)) && rhs.ty.is_integer() {
            let ty = rhs.ty.clone();
            self.retype_int_literal(&mut lhs, &ty);
        }
        if matches!(rhs.kind, TypedExprKind::Int(_)) && lhs.ty.is_integer() {
            let ty = lhs.ty.clone();
            self.retype_int_literal(&mut rhs, &ty);
        }
        if matches!(lhs.kind, TypedExprKind::Float(_)) && rhs.ty.is_float() {
            lhs.ty = rhs.ty.clone();
        }
        if matches!(rhs.kind, TypedExprKind::Float(_)) && lhs.ty.is_float() {
            rhs.ty = lhs.ty.clone();
        }

        let result_ty = match op {
            BinOp::And | BinOp::Or => {
                if !compatible(&Ty::Bool, &lhs.ty) || !compatible(&Ty::Bool, &rhs.ty) {
                    self.error("SAQ1004", "logical operators require `bool` operands", span);
                }
                Ty::Bool
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                if !lhs.ty.is_integer() || !rhs.ty.is_integer() {
                    self.error(
                        "SAQ1004",
                        "bitwise operators require integer operands",
                        span,
                    );
                }
                if lhs.ty != rhs.ty {
                    self.error(
                        "SAQ1004",
                        format!(
                            "operand types differ: `{}` and `{}`",
                            lhs.ty.display(),
                            rhs.ty.display()
                        ),
                        span,
                    );
                }
                lhs.ty.clone()
            }
            BinOp::Eq | BinOp::Ne => {
                if !compatible(&lhs.ty, &rhs.ty) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "cannot compare `{}` with `{}`",
                            lhs.ty.display(),
                            rhs.ty.display()
                        ),
                        span,
                    );
                } else if !type_supports_equality(&lhs.ty) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "type `{}` does not support `==`; compare fields explicitly",
                            lhs.ty.display()
                        ),
                        span,
                    );
                }
                Ty::Bool
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if !lhs.ty.is_numeric() || !rhs.ty.is_numeric() || lhs.ty != rhs.ty {
                    self.error(
                        "SAQ1004",
                        "ordering comparisons require matching numeric operands",
                        span,
                    );
                }
                Ty::Bool
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                if !lhs.ty.is_numeric() || !rhs.ty.is_numeric() || lhs.ty != rhs.ty {
                    self.error(
                        "SAQ1004",
                        format!(
                            "arithmetic requires matching numeric operands, found `{}` and `{}`",
                            lhs.ty.display(),
                            rhs.ty.display()
                        ),
                        span,
                    );
                }
                lhs.ty.clone()
            }
        };

        TypedExpr::new(
            TypedExprKind::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            result_ty,
            span,
        )
    }

    fn check_unary(
        &mut self,
        op: UnOp,
        expr: &Expr,
        span: Span,
        expected: Option<&Ty>,
    ) -> TypedExpr {
        if op == UnOp::Ref {
            if let Expr::Index {
                base,
                index,
                span: index_span,
            } = expr
            {
                if matches!(index.as_ref(), Expr::Range { .. }) {
                    return self.check_slice(base, index, *index_span);
                }
            }
        }
        if op == UnOp::Neg {
            if let Expr::Literal(literal) = expr {
                if let LiteralKind::Int(raw) = &literal.kind {
                    return self.check_negative_int_literal(raw, expected, literal.span);
                }
            }
        }
        let inner = self.check_expr(expr, None);
        match op {
            UnOp::Neg => {
                if !inner.ty.is_numeric() {
                    self.error(
                        "SAQ1004",
                        format!("cannot negate `{}`", inner.ty.display()),
                        span,
                    );
                }
                let ty = inner.ty.clone();
                TypedExpr::new(
                    TypedExprKind::Unary {
                        op,
                        expr: Box::new(inner),
                    },
                    ty,
                    span,
                )
            }
            UnOp::Not => {
                if !matches!(inner.ty, Ty::Bool) && !inner.ty.is_integer() {
                    self.error(
                        "SAQ1004",
                        format!("cannot apply `!` to `{}`", inner.ty.display()),
                        span,
                    );
                }
                let ty = inner.ty.clone();
                TypedExpr::new(
                    TypedExprKind::Unary {
                        op,
                        expr: Box::new(inner),
                    },
                    ty,
                    span,
                )
            }
            UnOp::Deref => {
                let ty = match inner.ty.clone() {
                    Ty::Ptr { inner, .. } => {
                        self.require_unsafe(true, span);
                        *inner
                    }
                    Ty::Ref { inner, .. } => *inner,
                    other => {
                        self.error(
                            "SAQ1004",
                            format!("cannot dereference `{}`", other.display()),
                            span,
                        );
                        Ty::Error
                    }
                };
                TypedExpr::new(
                    TypedExprKind::Unary {
                        op,
                        expr: Box::new(inner),
                    },
                    ty,
                    span,
                )
            }
            UnOp::Ref | UnOp::RefMut => {
                if !self.is_place(&inner) {
                    self.error(
                        "SAQ1004",
                        "can only take a reference to a place expression",
                        span,
                    );
                }
                if op == UnOp::RefMut && !self.is_mutable_place(&inner) {
                    self.error(
                        "SAQ1009",
                        "cannot take a mutable reference to an immutable place",
                        span,
                    );
                }
                let ty = Ty::Ref {
                    mutable: op == UnOp::RefMut,
                    inner: Box::new(inner.ty.clone()),
                };
                TypedExpr::new(
                    TypedExprKind::Unary {
                        op,
                        expr: Box::new(inner),
                    },
                    ty,
                    span,
                )
            }
        }
    }

    fn check_assign(&mut self, target: &Expr, value: &Expr, span: Span) -> TypedExpr {
        let target = self.check_expr(target, None);
        let value = self.check_expr(value, Some(&target.ty));
        let value = self.coerce_to(value, &target.ty);
        if !self.is_mutable_place(&target) {
            self.error(
                "SAQ1009",
                "cannot assign to an immutable or non-place expression",
                span,
            );
        }
        if !compatible(&target.ty, &value.ty) {
            self.error(
                "SAQ1004",
                format!(
                    "cannot assign `{}` to `{}`",
                    value.ty.display(),
                    target.ty.display()
                ),
                span,
            );
        }
        TypedExpr::new(
            TypedExprKind::Assign {
                target: Box::new(target),
                value: Box::new(value),
            },
            Ty::Unit,
            span,
        )
    }

    fn check_field(&mut self, base: &Expr, field: &Ident, span: Span) -> TypedExpr {
        let base = self.check_expr(base, None);
        let struct_name = match &base.ty {
            Ty::Struct(name) => Some((name.clone(), Vec::new())),
            Ty::Generic(name, args) => Some((name.clone(), args.clone())),
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => match inner.as_ref() {
                Ty::Struct(name) => Some((name.clone(), Vec::new())),
                Ty::Generic(name, args) => Some((name.clone(), args.clone())),
                _ => None,
            },
            _ => None,
        };
        let Some((struct_name, args)) = struct_name else {
            self.error(
                "SAQ1007",
                format!(
                    "cannot access field `{}` on `{}`",
                    field.name,
                    base.ty.display()
                ),
                span,
            );
            return TypedExpr::error(span);
        };
        let Some(info) = self.structs.get(&struct_name) else {
            self.error("SAQ1007", format!("unknown struct `{struct_name}`"), span);
            return TypedExpr::error(span);
        };
        let Some(field_info) = info.field(&field.name) else {
            self.error(
                "SAQ1007",
                format!("struct `{struct_name}` has no field `{}`", field.name),
                span,
            );
            return TypedExpr::error(span);
        };
        if !info.module.is_empty() && info.module != self.module_name && !field_info.public {
            self.error(
                "SAQ1007",
                format!(
                    "field `{}` of struct `{struct_name}` is private to module `{}`",
                    field.name, info.module
                ),
                span,
            );
            return TypedExpr::error(span);
        }
        let substitution: BTreeMap<String, Ty> =
            info.generic_params.iter().cloned().zip(args).collect();
        let ty = substitute(&field_info.ty, &substitution);
        let index = field_info.index;
        TypedExpr::new(
            TypedExprKind::Field {
                base: Box::new(base),
                field: field.name.clone(),
                index,
            },
            ty,
            span,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn check_struct_variant_init(
        &mut self,
        info: &EnumInfo,
        variant: &VariantInfo,
        path: &Path,
        fields: &[FieldInit],
        span: Span,
        expected: Option<&Ty>,
    ) -> TypedExpr {
        let enum_name = info.name.clone();
        let variant_name = variant.name.clone();
        let generics = self.current_generics();
        let explicit: Vec<Ty> = path
            .args
            .iter()
            .map(|arg| self.resolve_type(arg, &generics))
            .collect();
        let mut type_args = explicit;
        if type_args.is_empty() {
            if let Some(Ty::Generic(expected_name, expected_args)) = expected {
                if expected_name == &enum_name && expected_args.len() == info.generic_params.len() {
                    type_args = expected_args.clone();
                }
            }
        }
        if !info.generic_params.is_empty()
            && !type_args.is_empty()
            && type_args.len() != info.generic_params.len()
        {
            self.error(
                "SAQ1004",
                format!(
                    "enum `{enum_name}` expects {} type argument(s), found {}",
                    info.generic_params.len(),
                    type_args.len()
                ),
                span,
            );
            type_args.truncate(info.generic_params.len());
            while type_args.len() < info.generic_params.len() {
                type_args.push(Ty::Error);
            }
        }
        let infer = !info.generic_params.is_empty() && type_args.is_empty();
        let mut substitution: BTreeMap<String, Ty> = info
            .generic_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();

        let mut provided: Vec<(String, TypedExpr)> = Vec::new();
        let mut seen = HashSet::new();
        for field in fields {
            let field_name = field.name.name.clone();
            if !seen.insert(field_name.clone()) {
                self.error(
                    "SAQ1007",
                    format!("field `{field_name}` initialized twice"),
                    field.span,
                );
            }
            let Some(index) = variant
                .field_names
                .iter()
                .position(|name| name == &field_name)
            else {
                self.error(
                    "SAQ1007",
                    format!(
                        "enum variant `{enum_name}::{variant_name}` has no field `{field_name}`"
                    ),
                    field.span,
                );
                continue;
            };
            let pattern_ty = variant.fields.get(index).cloned().unwrap_or(Ty::Error);
            let field_ty = substitute(&pattern_ty, &substitution);
            let value = if infer {
                let value = self.check_expr(&field.value, None);
                unify_pattern(&pattern_ty, &value.ty, &mut substitution);
                value
            } else {
                let value = self.check_expr(&field.value, Some(&field_ty));
                self.coerce_to(value, &field_ty)
            };
            provided.push((field_name, value));
        }

        if infer {
            for param in &info.generic_params {
                match substitution.get(param) {
                    Some(ty) => type_args.push(ty.clone()),
                    None => {
                        self.error(
                            "SAQ1004",
                            format!("cannot infer type parameter `{param}` for `{enum_name}`"),
                            span,
                        );
                        type_args.push(Ty::Error);
                    }
                }
            }
            substitution = info
                .generic_params
                .iter()
                .cloned()
                .zip(type_args.iter().cloned())
                .collect();
        }

        let mut ordered = Vec::new();
        for (index, field_name) in variant.field_names.iter().enumerate() {
            let field_ty = variant
                .fields
                .get(index)
                .cloned()
                .map(|ty| substitute(&ty, &substitution))
                .unwrap_or(Ty::Error);
            if let Some(position) = provided.iter().position(|(name, _)| name == field_name) {
                let (_, mut value) = provided.remove(position);
                if matches!(value.kind, TypedExprKind::Int(_)) && field_ty.is_integer() {
                    value.ty = field_ty.clone();
                }
                if matches!(value.kind, TypedExprKind::Float(_)) && field_ty.is_float() {
                    value.ty = field_ty.clone();
                }
                value = self.coerce_to(value, &field_ty);
                if !compatible(&field_ty, &value.ty) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "field `{field_name}` expects `{}`, found `{}`",
                            field_ty.display(),
                            value.ty.display()
                        ),
                        value.span,
                    );
                }
                ordered.push(value);
            } else {
                self.error(
                    "SAQ1008",
                    format!(
                        "missing field `{field_name}` in `{enum_name}::{variant_name}` initializer"
                    ),
                    span,
                );
                ordered.push(TypedExpr::error(span));
            }
        }

        let ty = if info.generic_params.is_empty() {
            Ty::Enum(info.name.clone())
        } else {
            Ty::Generic(info.name.clone(), type_args.clone())
        };
        TypedExpr::new(
            TypedExprKind::EnumInit {
                enum_name,
                type_args,
                variant: variant_name,
                fields: ordered,
            },
            ty,
            span,
        )
    }

    fn check_struct_init(
        &mut self,
        path: &Path,
        fields: &[FieldInit],
        span: Span,
        expected: Option<&Ty>,
    ) -> TypedExpr {
        if path.segments.len() == 2 {
            let enum_name = path.segments[0].name.clone();
            let variant_name = path.segments[1].name.clone();
            if let Some(info) = self.enums.get(&enum_name).cloned() {
                if let Some(variant) = info.variant(&variant_name).cloned() {
                    return self
                        .check_struct_variant_init(&info, &variant, path, fields, span, expected);
                }
            }
        }
        let name = path.as_string();
        let Some(info) = self.structs.get(&name).cloned() else {
            self.error("SAQ1007", format!("unknown struct `{name}`"), span);
            return TypedExpr::error(span);
        };
        let generics = self.current_generics();
        let explicit: Vec<Ty> = path
            .args
            .iter()
            .map(|arg| self.resolve_type(arg, &generics))
            .collect();
        let mut type_args = explicit.clone();
        if info.generic_params.is_empty() {
            if !type_args.is_empty() {
                self.error(
                    "SAQ1004",
                    format!("struct `{name}` does not take type arguments"),
                    span,
                );
                type_args.clear();
            }
        } else if type_args.is_empty() {
            if let Some(Ty::Generic(expected_name, expected_args)) = expected {
                if expected_name == &name {
                    type_args = expected_args.clone();
                }
            }
        }
        if !info.generic_params.is_empty()
            && !type_args.is_empty()
            && type_args.len() != info.generic_params.len()
        {
            self.error(
                "SAQ1004",
                format!(
                    "struct `{name}` expects {} type argument(s), found {}",
                    info.generic_params.len(),
                    type_args.len()
                ),
                span,
            );
            type_args.truncate(info.generic_params.len());
            while type_args.len() < info.generic_params.len() {
                type_args.push(Ty::Error);
            }
        }

        let mut substitution: BTreeMap<String, Ty> = info
            .generic_params
            .iter()
            .cloned()
            .zip(type_args.iter().cloned())
            .collect();
        let infer = !info.generic_params.is_empty() && type_args.is_empty();

        let mut typed_fields: Vec<(String, TypedExpr)> = Vec::new();
        let mut seen = HashSet::new();
        for field in fields {
            if !seen.insert(field.name.name.clone()) {
                self.error(
                    "SAQ1007",
                    format!("field `{}` initialized twice", field.name.name),
                    field.span,
                );
            }
            let Some(field_info) = info.field(&field.name.name) else {
                self.error(
                    "SAQ1007",
                    format!("struct `{name}` has no field `{}`", field.name.name),
                    field.span,
                );
                continue;
            };
            if !info.module.is_empty() && info.module != self.module_name && !field_info.public {
                self.error(
                    "SAQ1007",
                    format!(
                        "field `{}` of struct `{name}` is private to module `{}`",
                        field.name.name, info.module
                    ),
                    field.span,
                );
                continue;
            }
            let field_ty = substitute(&field_info.ty, &substitution);
            let value = if infer {
                let value = self.check_expr(&field.value, None);
                unify_pattern(&field_info.ty, &value.ty, &mut substitution);
                value
            } else {
                let value = self.check_expr(&field.value, Some(&field_ty));
                self.coerce_to(value, &field_ty)
            };
            typed_fields.push((field.name.name.clone(), value));
        }

        if infer {
            for param in &info.generic_params {
                match substitution.get(param) {
                    Some(ty) => type_args.push(ty.clone()),
                    None => {
                        self.error(
                            "SAQ1004",
                            format!("cannot infer type parameter `{param}` for `{name}`"),
                            span,
                        );
                        type_args.push(Ty::Error);
                    }
                }
            }
            substitution = info
                .generic_params
                .iter()
                .cloned()
                .zip(type_args.iter().cloned())
                .collect();
        }

        for (field_name, value) in &mut typed_fields {
            let Some(field_info) = info.field(field_name) else {
                continue;
            };
            let field_ty = substitute(&field_info.ty, &substitution);
            if matches!(value.kind, TypedExprKind::Int(_)) && field_ty.is_integer() {
                self.retype_int_literal(value, &field_ty);
            }
            if matches!(value.kind, TypedExprKind::Float(_)) && field_ty.is_float() {
                value.ty = field_ty.clone();
            }
            *value = self.coerce_to(value.clone(), &field_ty);
            if !compatible(&field_ty, &value.ty) {
                self.error(
                    "SAQ1004",
                    format!(
                        "field `{}` expects `{}`, found `{}`",
                        field_name,
                        field_ty.display(),
                        value.ty.display()
                    ),
                    value.span,
                );
            }
        }
        for field in &info.fields {
            if !seen.contains(&field.name) {
                self.error(
                    "SAQ1008",
                    format!("missing field `{}` in `{name}` initializer", field.name),
                    span,
                );
            }
        }
        for (param, bounds) in &info.generic_bounds {
            if let Some(concrete) = substitution.get(param) {
                self.check_bounds(concrete, bounds, span);
            }
        }
        let ty = if info.generic_params.is_empty() {
            Ty::Struct(info.name)
        } else {
            Ty::Generic(info.name, type_args.clone())
        };
        TypedExpr::new(
            TypedExprKind::StructInit {
                name,
                type_args,
                fields: typed_fields,
            },
            ty,
            span,
        )
    }

    fn check_if(
        &mut self,
        cond: &Expr,
        then_branch: &Block,
        else_branch: Option<&Expr>,
        span: Span,
    ) -> TypedExpr {
        let cond = self.check_expr(cond, Some(&Ty::Bool));
        if !compatible(&Ty::Bool, &cond.ty) {
            self.error(
                "SAQ1004",
                format!("if condition must be `bool`, found `{}`", cond.ty.display()),
                cond.span,
            );
        }
        let then_block = self.check_block(then_branch, None);
        let else_branch = else_branch.map(|expr| Box::new(self.check_expr(expr, None)));
        let ty = match &else_branch {
            None => Ty::Unit,
            Some(else_expr) => {
                unify_branch_types(&then_block.ty, &else_expr.ty).unwrap_or_else(|| {
                    self.error(
                        "SAQ1004",
                        format!(
                            "if branches have incompatible types `{}` and `{}`",
                            then_block.ty.display(),
                            else_expr.ty.display()
                        ),
                        span,
                    );
                    Ty::Error
                })
            }
        };
        TypedExpr::new(
            TypedExprKind::If {
                cond: Box::new(cond),
                then_block,
                else_branch,
            },
            ty,
            span,
        )
    }

    fn check_match(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        span: Span,
        expected: Option<&Ty>,
    ) -> TypedExpr {
        let scrutinee = self.check_expr(scrutinee, None);
        let mut typed_arms = Vec::new();
        let mut result_ty: Option<Ty> = None;
        for arm in arms {
            self.scopes.push(BTreeMap::new());
            let pattern = self.check_pattern(&arm.pattern, &scrutinee.ty);
            if !matches!(arm.pattern, Pattern::Or(..)) {
                self.collect_typed_pattern_bindings(&pattern, arm.span);
            }
            let guard = arm.guard.as_ref().map(|guard| {
                let guard = self.check_expr(guard, Some(&Ty::Bool));
                if !compatible(&Ty::Bool, &guard.ty) {
                    self.error("SAQ1004", "match guard must be `bool`", guard.span);
                }
                guard
            });
            let body = self.check_expr(&arm.body, expected);
            self.scopes.pop();
            result_ty = Some(match result_ty {
                None => body.ty.clone(),
                Some(previous) => unify_branch_types(&previous, &body.ty).unwrap_or_else(|| {
                    self.error(
                        "SAQ1004",
                        format!(
                            "match arms have incompatible types `{}` and `{}`",
                            previous.display(),
                            body.ty.display()
                        ),
                        arm.span,
                    );
                    Ty::Error
                }),
            });
            typed_arms.push(TypedArm {
                pattern,
                guard,
                body,
                span: arm.span,
            });
        }
        self.check_match_exhaustive(&scrutinee.ty, &typed_arms, span);
        TypedExpr::new(
            TypedExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms: typed_arms,
            },
            result_ty.unwrap_or(Ty::Unit),
            span,
        )
    }

    fn check_match_exhaustive(&mut self, scrutinee: &Ty, arms: &[TypedArm], span: Span) {
        let unguarded: Vec<&TypedPattern> = arms
            .iter()
            .filter(|arm| arm.guard.is_none())
            .map(|arm| &arm.pattern)
            .collect();
        if unguarded
            .iter()
            .any(|pattern| typed_pattern_is_catch_all(pattern))
        {
            return;
        }
        // Patterns on `&T` are matched against the pointee's shape.  Without
        // stripping the reference, `match &enum_value` used to skip the
        // exhaustiveness check entirely.
        let scrutinee = match scrutinee {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => inner.as_ref(),
            other => other,
        };
        match scrutinee {
            Ty::Bool => {
                let mut seen = (false, false);
                for pattern in &unguarded {
                    collect_typed_bool_patterns(pattern, &mut seen);
                }
                if !seen.0 || !seen.1 {
                    let missing = match (seen.0, seen.1) {
                        (false, false) => "true and false",
                        (false, true) => "true",
                        (true, false) => "false",
                        (true, true) => unreachable!(),
                    };
                    self.error(
                        "SAQ1037",
                        format!("non-exhaustive `bool` match; missing {missing}"),
                        span,
                    );
                }
            }
            Ty::Enum(name) | Ty::Generic(name, _) => {
                let Some(info) = self.enums.get(name).cloned() else {
                    // A generic type that is not an enum has no structural
                    // patterns we can prove exhaustive; require a catch-all.
                    self.error(
                        "SAQ1037",
                        format!(
                            "non-exhaustive match on `{}`; add a wildcard arm",
                            scrutinee.display()
                        ),
                        span,
                    );
                    return;
                };
                let mut seen = BTreeSet::new();
                for pattern in &unguarded {
                    collect_typed_enum_variants(pattern, name, &mut seen);
                }
                let missing = info
                    .variants
                    .iter()
                    .filter(|variant| !seen.contains(&variant.name))
                    .map(|variant| format!("{}::{}", name, variant.name))
                    .collect::<Vec<_>>();
                if !missing.is_empty() {
                    self.error(
                        "SAQ1037",
                        format!(
                            "non-exhaustive match on `{name}`; missing {}",
                            missing.join(", ")
                        ),
                        span,
                    );
                    return;
                }
                // Variant names alone are not enough: `E::Only(0)` does not
                // cover `E::Only(5)`.  Require one unguarded, irrefutable
                // pattern per variant unless a wildcard arm already covers
                // the whole match (handled above).
                let partial = info
                    .variants
                    .iter()
                    .filter(|variant| {
                        !match_arms_cover_variant(&unguarded, name, variant, &self.enums)
                    })
                    .map(|variant| format!("{}::{}", name, variant.name))
                    .collect::<Vec<_>>();
                if !partial.is_empty() {
                    self.error(
                        "SAQ1037",
                        format!(
                            "non-exhaustive match on `{name}`; payload patterns do not cover {}",
                            partial.join(", ")
                        ),
                        span,
                    );
                }
            }
            Ty::Struct(name) => {
                let exhaustive = unguarded.iter().any(|pattern| {
                    matches!(
                        pattern,
                        TypedPattern::Struct {
                            name: pattern_name,
                            fields,
                        } if pattern_name == name
                            && fields
                                .iter()
                                .all(|(_, field)| pattern_is_irrefutable(field))
                    ) || pattern_is_irrefutable(pattern)
                });
                if !exhaustive {
                    self.error(
                        "SAQ1037",
                        format!(
                            "non-exhaustive match on `{name}`; add a wildcard arm or bind every field"
                        ),
                        span,
                    );
                }
            }
            Ty::Error | Ty::Never => {}
            other => {
                // Integers, chars, strings, arrays, slices, tuples and dyn
                // objects have no finite variant set here.  Rust would perform
                // range/value analysis for integers; until that exists, require
                // an explicit catch-all so the code generator can never fall
                // through to an uninitialised result slot.
                self.error(
                    "SAQ1037",
                    format!(
                        "non-exhaustive match on `{}`; add a wildcard arm",
                        other.display()
                    ),
                    span,
                );
            }
        }
    }

    fn check_pattern(&mut self, pattern: &Pattern, scrutinee: &Ty) -> TypedPattern {
        self.check_pattern_with_bindings(pattern, scrutinee, None)
    }

    fn check_pattern_with_bindings(
        &mut self,
        pattern: &Pattern,
        scrutinee: &Ty,
        shared: Option<&BTreeMap<String, (LocalId, Ty)>>,
    ) -> TypedPattern {
        match pattern {
            Pattern::Wildcard(_) => TypedPattern::Wildcard,
            Pattern::Literal(literal) => match &literal.kind {
                LiteralKind::Int(raw) => {
                    let Some(magnitude) = parse_int_literal_u128(raw) else {
                        self.error(
                            "SAQ1004",
                            format!("integer pattern `{raw}` does not fit in 128 bits"),
                            literal.span,
                        );
                        return TypedPattern::Int(0);
                    };
                    if scrutinee.is_integer() && !positive_int_literal_fits(magnitude, scrutinee) {
                        self.error(
                            "SAQ1004",
                            format!(
                                "integer pattern `{magnitude}` does not fit in `{}`",
                                scrutinee.display()
                            ),
                            literal.span,
                        );
                    }
                    TypedPattern::Int(magnitude as i128)
                }
                LiteralKind::Bool(value) => TypedPattern::Bool(*value),
                LiteralKind::String(_) => {
                    self.error(
                        "SAQ1014",
                        "string patterns are not supported yet",
                        literal.span,
                    );
                    TypedPattern::Wildcard
                }
                LiteralKind::Float(_) | LiteralKind::Char(_) => {
                    self.error(
                        "SAQ1014",
                        "this pattern form is not supported yet",
                        literal.span,
                    );
                    TypedPattern::Wildcard
                }
            },
            Pattern::Binding {
                name,
                mutable,
                span: _,
                ..
            } => self.bind_pattern_local(name, scrutinee, *mutable, shared),
            Pattern::Path(path) => {
                if path.segments.len() == 2 {
                    let enum_name = &path.segments[0].name;
                    let variant_name = &path.segments[1].name;
                    if self.enums.contains_key(enum_name) {
                        let base = strip_receiver(scrutinee);
                        let same_enum = matches!(
                            base,
                            Ty::Enum(name) | Ty::Generic(name, _) if name == enum_name
                        );
                        if !same_enum {
                            self.error(
                                "SAQ1004",
                                format!(
                                    "pattern `{}::{variant_name}` cannot match a value of type `{}`",
                                    enum_name,
                                    scrutinee.display()
                                ),
                                path.span,
                            );
                            return TypedPattern::Wildcard;
                        }
                        if let Some(info) = self.enums.get(enum_name) {
                            if let Some(variant) = info.variant(variant_name) {
                                if variant.fields.is_empty() {
                                    return TypedPattern::EnumVariant {
                                        enum_name: enum_name.clone(),
                                        variant: variant_name.clone(),
                                        fields: Vec::new(),
                                    };
                                }
                            }
                        }
                    }
                }
                if path.segments.len() == 1 {
                    let base = strip_receiver(scrutinee);
                    if let Ty::Enum(enum_name) = base {
                        if self
                            .enums
                            .get(enum_name)
                            .and_then(|info| info.variant(&path.segments[0].name))
                            .is_some()
                        {
                            return TypedPattern::EnumVariant {
                                enum_name: enum_name.clone(),
                                variant: path.segments[0].name.clone(),
                                fields: Vec::new(),
                            };
                        }
                    }
                    return self.bind_pattern_local(&path.segments[0], scrutinee, false, shared);
                }
                self.error("SAQ1014", "unsupported pattern", path.span);
                TypedPattern::Wildcard
            }
            Pattern::TupleStruct {
                path, elems, span, ..
            } => {
                if path.segments.len() == 2 {
                    let enum_name = path.segments[0].name.clone();
                    let variant_name = path.segments[1].name.clone();
                    let base = strip_receiver(scrutinee);
                    if self.enums.contains_key(&enum_name)
                        && !matches!(
                            base,
                            Ty::Enum(name) | Ty::Generic(name, _) if name == &enum_name
                        )
                    {
                        self.error(
                            "SAQ1004",
                            format!(
                                "pattern `{enum_name}::{variant_name}` cannot match a value of type `{}`",
                                scrutinee.display()
                            ),
                            *span,
                        );
                        return TypedPattern::Wildcard;
                    }
                    if let Some(info) = self.enums.get(&enum_name).cloned() {
                        if let Some(variant) = info.variant(&variant_name).cloned() {
                            if elems.len() != variant.fields.len() {
                                self.error(
                                    "SAQ1005",
                                    format!(
                                        "variant `{enum_name}::{variant_name}` binds {} field(s), found {}",
                                        variant.fields.len(),
                                        elems.len()
                                    ),
                                    *span,
                                );
                            }
                            let type_args = match scrutinee {
                                Ty::Generic(name, args) if name == &enum_name => args.clone(),
                                _ => Vec::new(),
                            };
                            let substitution: BTreeMap<String, Ty> =
                                info.generic_params.iter().cloned().zip(type_args).collect();
                            let fields = elems
                                .iter()
                                .enumerate()
                                .map(|(index, pattern)| {
                                    let ty = variant
                                        .fields
                                        .get(index)
                                        .cloned()
                                        .map(|ty| substitute(&ty, &substitution))
                                        .unwrap_or(Ty::Error);
                                    self.check_pattern_with_bindings(pattern, &ty, shared)
                                })
                                .collect();
                            return TypedPattern::EnumVariant {
                                enum_name,
                                variant: variant_name,
                                fields,
                            };
                        }
                    }
                }
                self.error("SAQ1014", "unsupported tuple pattern", *span);
                TypedPattern::Wildcard
            }
            Pattern::Struct {
                path,
                fields,
                span,
                rest,
            } => {
                if path.segments.len() == 2 {
                    let enum_name = path.segments[0].name.clone();
                    let variant_name = path.segments[1].name.clone();
                    let base = strip_receiver(scrutinee);
                    if self.enums.contains_key(&enum_name)
                        && !matches!(
                            base,
                            Ty::Enum(name) | Ty::Generic(name, _) if name == &enum_name
                        )
                    {
                        self.error(
                            "SAQ1004",
                            format!(
                                "pattern `{enum_name}::{variant_name}` cannot match a value of type `{}`",
                                scrutinee.display()
                            ),
                            *span,
                        );
                        return TypedPattern::Wildcard;
                    }
                    if let Some(info) = self.enums.get(&enum_name).cloned() {
                        if let Some(variant) = info.variant(&variant_name).cloned() {
                            let type_args = match scrutinee {
                                Ty::Generic(name, args) if name == &enum_name => args.clone(),
                                _ => Vec::new(),
                            };
                            let substitution: BTreeMap<String, Ty> =
                                info.generic_params.iter().cloned().zip(type_args).collect();
                            for (field_name, _) in fields {
                                if !variant
                                    .field_names
                                    .iter()
                                    .any(|name| name == &field_name.name)
                                {
                                    self.error(
                                        "SAQ1007",
                                        format!(
                                            "enum variant `{enum_name}::{variant_name}` has no field `{}`",
                                            field_name.name
                                        ),
                                        field_name.span,
                                    );
                                }
                            }
                            let mut typed = Vec::new();
                            for (index, field_name) in variant.field_names.iter().enumerate() {
                                let field_ty = variant
                                    .fields
                                    .get(index)
                                    .cloned()
                                    .map(|ty| substitute(&ty, &substitution))
                                    .unwrap_or(Ty::Error);
                                if let Some((_, field_pattern)) =
                                    fields.iter().find(|(name, _)| &name.name == field_name)
                                {
                                    typed.push(self.check_pattern_with_bindings(
                                        field_pattern,
                                        &field_ty,
                                        shared,
                                    ));
                                } else {
                                    typed.push(TypedPattern::Wildcard);
                                }
                            }
                            let _ = rest;
                            return TypedPattern::EnumVariant {
                                enum_name,
                                variant: variant_name,
                                fields: typed,
                            };
                        }
                    }
                }
                let name = path.as_string();
                let base = strip_receiver(scrutinee);
                if !matches!(
                    base,
                    Ty::Struct(struct_name) | Ty::Generic(struct_name, _)
                        if struct_name == &name
                ) {
                    self.error(
                        "SAQ1004",
                        format!(
                            "struct pattern `{name}` cannot match a value of type `{}`",
                            scrutinee.display()
                        ),
                        *span,
                    );
                    return TypedPattern::Wildcard;
                }
                let Some(info) = self.structs.get(&name).cloned() else {
                    self.error("SAQ1007", format!("unknown struct `{name}`"), *span);
                    return TypedPattern::Wildcard;
                };
                let type_args = match scrutinee {
                    Ty::Generic(generic_name, args) if generic_name == &name => args.clone(),
                    _ => Vec::new(),
                };
                let substitution: BTreeMap<String, Ty> =
                    info.generic_params.iter().cloned().zip(type_args).collect();
                let mut typed = Vec::new();
                for (field_name, field_pattern) in fields {
                    let Some(field_info) = info.field(&field_name.name) else {
                        self.error(
                            "SAQ1007",
                            format!("struct `{name}` has no field `{}`", field_name.name),
                            field_name.span,
                        );
                        continue;
                    };
                    let field_ty = substitute(&field_info.ty, &substitution);
                    let pattern =
                        self.check_pattern_with_bindings(field_pattern, &field_ty, shared);
                    typed.push((field_name.name.clone(), pattern));
                }
                TypedPattern::Struct {
                    name,
                    fields: typed,
                }
            }
            Pattern::Or(alternatives, span) => {
                if alternatives.is_empty() {
                    self.error(
                        "SAQ1014",
                        "or-pattern needs at least one alternative",
                        *span,
                    );
                    return TypedPattern::Wildcard;
                }
                let first = self.check_pattern_with_bindings(&alternatives[0], scrutinee, None);
                let shared_bindings =
                    self.collect_typed_pattern_bindings(&first, alternatives[0].span());
                let mut typed = vec![first];
                for alternative in &alternatives[1..] {
                    let checked = self.check_pattern_with_bindings(
                        alternative,
                        scrutinee,
                        Some(&shared_bindings),
                    );
                    let bindings =
                        self.collect_typed_pattern_bindings(&checked, alternative.span());
                    for name in shared_bindings.keys() {
                        if !bindings.contains_key(name) {
                            self.error(
                                "SAQ1007",
                                format!("or-pattern alternative does not bind `{name}`"),
                                alternative.span(),
                            );
                        }
                    }
                    for name in bindings.keys() {
                        if !shared_bindings.contains_key(name) {
                            self.error(
                                "SAQ1007",
                                format!(
                                    "or-pattern alternative binds `{name}`, which other alternatives do not"
                                ),
                                alternative.span(),
                            );
                        }
                    }
                    typed.push(checked);
                }
                TypedPattern::Or(typed)
            }
            Pattern::Tuple(items, span) => {
                let base = strip_receiver(scrutinee);
                let Some(name) = (match base {
                    Ty::Struct(name) => Some(name.clone()),
                    _ => None,
                }) else {
                    self.error(
                        "SAQ1004",
                        format!(
                            "tuple pattern cannot match a value of type `{}`",
                            scrutinee.display()
                        ),
                        *span,
                    );
                    return TypedPattern::Wildcard;
                };
                let Some(info) = self.structs.get(&name).cloned() else {
                    self.error("SAQ1007", format!("unknown struct `{name}`"), *span);
                    return TypedPattern::Wildcard;
                };
                if items.len() != info.fields.len() {
                    self.error(
                        "SAQ1005",
                        format!(
                            "tuple pattern for `{}` expects {} value(s), found {}",
                            scrutinee.display(),
                            info.fields.len(),
                            items.len()
                        ),
                        *span,
                    );
                    return TypedPattern::Wildcard;
                }
                let fields = items
                    .iter()
                    .enumerate()
                    .map(|(index, pattern)| {
                        let field_ty = info
                            .fields
                            .get(index)
                            .map(|field| field.ty.clone())
                            .unwrap_or(Ty::Error);
                        (
                            index.to_string(),
                            self.check_pattern_with_bindings(pattern, &field_ty, shared),
                        )
                    })
                    .collect();
                TypedPattern::Struct { name, fields }
            }
        }
    }

    // -----------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------

    fn bind_pattern_local(
        &mut self,
        name: &Ident,
        scrutinee: &Ty,
        mutable: bool,
        shared: Option<&BTreeMap<String, (LocalId, Ty)>>,
    ) -> TypedPattern {
        if let Some(shared) = shared {
            if let Some((local, shared_ty)) = shared.get(&name.name) {
                if shared_ty != scrutinee
                    && !matches!(shared_ty, Ty::Error)
                    && !matches!(scrutinee, Ty::Error)
                {
                    self.error(
                        "SAQ1004",
                        format!(
                            "or-pattern binding `{}` has type `{}` in one alternative and `{}` in another",
                            name.name,
                            shared_ty.display(),
                            scrutinee.display()
                        ),
                        name.span,
                    );
                }
                return TypedPattern::Binding(*local);
            }
        }
        let local = self.add_local(&name.name, scrutinee.clone(), mutable);
        TypedPattern::Binding(local)
    }

    fn collect_typed_pattern_bindings(
        &mut self,
        pattern: &TypedPattern,
        span: Span,
    ) -> BTreeMap<String, (LocalId, Ty)> {
        let mut bindings = BTreeMap::new();
        let mut duplicates = BTreeSet::new();
        self.collect_typed_pattern_bindings_into(pattern, &mut bindings, &mut duplicates);
        for name in duplicates {
            self.error(
                "SAQ1007",
                format!("duplicate binding `{name}` in pattern"),
                span,
            );
        }
        bindings
    }

    fn collect_typed_pattern_bindings_into(
        &self,
        pattern: &TypedPattern,
        bindings: &mut BTreeMap<String, (LocalId, Ty)>,
        duplicates: &mut BTreeSet<String>,
    ) {
        match pattern {
            TypedPattern::Binding(local) => {
                if let Some(info) = self.locals.get(local.0 as usize) {
                    if bindings
                        .insert(info.name.clone(), (*local, info.ty.clone()))
                        .is_some()
                    {
                        duplicates.insert(info.name.clone());
                    }
                }
            }
            TypedPattern::EnumVariant { fields, .. } => {
                for field in fields {
                    self.collect_typed_pattern_bindings_into(field, bindings, duplicates);
                }
            }
            TypedPattern::Struct { fields, .. } => {
                for (_, field) in fields {
                    self.collect_typed_pattern_bindings_into(field, bindings, duplicates);
                }
            }
            TypedPattern::Or(alternatives) => {
                if let Some(first) = alternatives.first() {
                    self.collect_typed_pattern_bindings_into(first, bindings, duplicates);
                }
            }
            TypedPattern::Wildcard | TypedPattern::Int(_) | TypedPattern::Bool(_) => {}
        }
    }

    fn current_ret(&self) -> Ty {
        self.current
            .as_ref()
            .map(|current| current.ret.clone())
            .unwrap_or(Ty::Unit)
    }

    fn current_is_async(&self) -> bool {
        self.current
            .as_ref()
            .map(|current| current.is_async)
            .unwrap_or(false)
    }

    fn validate_type_lifetime_arguments(
        &mut self,
        ty: &Type,
        declared: &BTreeSet<String>,
        span: Span,
    ) {
        match ty {
            Type::Path(path) => {
                if !path.lifetime_args.is_empty() {
                    let name = path.as_string();
                    let expected = self
                        .structs
                        .get(&name)
                        .map(|info| info.lifetime_params.len())
                        .or_else(|| self.enums.get(&name).map(|info| info.lifetime_params.len()));
                    if let Some(expected) = expected {
                        if expected == 0 {
                            self.error(
                                "SAQ1004",
                                format!("type `{name}` does not take lifetime arguments"),
                                span,
                            );
                        } else if path.lifetime_args.len() != expected {
                            self.error(
                                "SAQ1004",
                                format!(
                                    "type `{name}` expects {expected} lifetime argument(s), found {}",
                                    path.lifetime_args.len()
                                ),
                                span,
                            );
                        }
                        for lifetime in &path.lifetime_args {
                            if lifetime != "'static"
                                && lifetime != "'_"
                                && !declared.contains(lifetime)
                            {
                                self.error(
                                    "SAQ1004",
                                    format!("undeclared lifetime `{lifetime}`"),
                                    span,
                                );
                            }
                        }
                    }
                }
                for arg in &path.args {
                    self.validate_type_lifetime_arguments(arg, declared, span);
                }
            }
            Type::Ref { inner, .. } | Type::Pointer { inner, .. } | Type::Slice(inner, _) => {
                self.validate_type_lifetime_arguments(inner, declared, span)
            }
            Type::Array { element, .. } => {
                self.validate_type_lifetime_arguments(element, declared, span)
            }
            Type::Tuple(types, _) => {
                for ty in types {
                    self.validate_type_lifetime_arguments(ty, declared, span);
                }
            }
            Type::Fn {
                for_lifetimes,
                params,
                ret,
                ..
            } => {
                let mut local = declared.clone();
                local.extend(for_lifetimes.iter().cloned());
                for param in params {
                    self.validate_type_lifetime_arguments(param, &local, span);
                }
                if let Some(ret) = ret {
                    self.validate_type_lifetime_arguments(ret, &local, span);
                }
            }
            Type::Dyn { bounds, .. } => {
                for bound in bounds {
                    for arg in &bound.path.args {
                        self.validate_type_lifetime_arguments(arg, declared, span);
                    }
                }
            }
            Type::Unit(_) | Type::Never(_) | Type::Infer(_) => {}
        }
    }

    fn check_struct_invariants(&mut self, definition: &StructDef) {
        if definition.invariants.is_empty() {
            return;
        }
        let Some(info) = self.structs.get(&definition.name.name).cloned() else {
            return;
        };
        let self_ty = if info.generic_params.is_empty() {
            Ty::Struct(info.name.clone())
        } else {
            Ty::Generic(
                info.name.clone(),
                info.generic_params
                    .iter()
                    .map(|param| Ty::Param(param.clone()))
                    .collect(),
            )
        };
        let locals_before = self.locals.len();
        let scopes_before = self.scopes.len();
        self.scopes.push(BTreeMap::new());
        let self_local = self.add_local("self", self_ty, false);
        let mut invariants = Vec::new();
        for block in &definition.invariants {
            let checked = self.check_block(block, Some(&Ty::Bool));
            if !checked.stmts.is_empty() {
                self.error(
                    "SAQ1028",
                    "a struct invariant must be a single expression without statements".to_string(),
                    block.span,
                );
                continue;
            }
            let Some(tail) = checked.tail else {
                self.error(
                    "SAQ1038",
                    "a struct invariant must produce a `bool`".to_string(),
                    block.span,
                );
                continue;
            };
            let tail = *tail;
            if !compatible(&tail.ty, &Ty::Bool) {
                self.error(
                    "SAQ1038",
                    format!(
                        "struct invariant must have type `bool`, found `{}`",
                        tail.ty.display()
                    ),
                    block.span,
                );
                continue;
            }
            let mut used = BTreeSet::new();
            collect_typed_expr_locals(&tail, &mut used);
            used.remove(&self_local);
            if !used.is_empty() {
                self.error(
                    "SAQ1028",
                    "a struct invariant cannot declare or reference locals other than `self`"
                        .to_string(),
                    block.span,
                );
                continue;
            }
            invariants.push(tail);
        }
        self.scopes.truncate(scopes_before);
        self.locals.truncate(locals_before);
        if !invariants.is_empty() {
            if let Some(info) = self.structs.get_mut(&definition.name.name) {
                info.invariants = invariants;
                info.invariant_self = Some(self_local);
            }
        }
    }

    fn validate_where_clause(
        &mut self,
        predicates: &[WherePredicate],
        declared: &BTreeSet<String>,
    ) {
        for predicate in predicates {
            let mut local = declared.clone();
            let mut seen = BTreeSet::new();
            for lifetime in &predicate.for_lifetimes {
                if !seen.insert(lifetime.clone()) {
                    self.error(
                        "SAQ1004",
                        format!("duplicate higher-ranked lifetime `{lifetime}`"),
                        predicate.span,
                    );
                }
                if declared.contains(lifetime) {
                    self.error(
                        "SAQ1004",
                        format!("higher-ranked lifetime `{lifetime}` shadows an outer lifetime"),
                        predicate.span,
                    );
                }
                local.insert(lifetime.clone());
            }
            self.validate_type_lifetimes(&predicate.ty, &local, predicate.span);
            self.validate_type_lifetime_arguments(&predicate.ty, &local, predicate.span);
            for bound in &predicate.bounds {
                for lifetime in &bound.lifetime_args {
                    if lifetime != "'static" && lifetime != "'_" && !local.contains(lifetime) {
                        self.error(
                            "SAQ1004",
                            format!("undeclared lifetime `{lifetime}`"),
                            bound.span,
                        );
                    }
                }
                for arg in &bound.args {
                    self.validate_type_lifetimes(arg, &local, bound.span);
                    self.validate_type_lifetime_arguments(arg, &local, bound.span);
                }
            }
        }
    }

    fn validate_lifetime_bounds(
        &mut self,
        generics: &[GenericParam],
        declared: &BTreeSet<String>,
        span: Span,
    ) {
        let mut seen = BTreeSet::new();
        for param in generics {
            if param.name.name.starts_with('\'') && !seen.insert(param.name.name.clone()) {
                self.error(
                    "SAQ1004",
                    format!("duplicate lifetime parameter `{}`", param.name.name),
                    span,
                );
            }
            for bound in &param.lifetime_bounds {
                if bound != "'static" && !declared.contains(bound) {
                    self.error(
                        "SAQ1004",
                        format!("undeclared lifetime bound `{bound}`"),
                        span,
                    );
                }
            }
        }
    }

    fn validate_type_lifetimes(&mut self, ty: &Type, declared: &BTreeSet<String>, span: Span) {
        match ty {
            Type::Ref {
                lifetime: Some(lifetime),
                inner,
                ..
            } => {
                if lifetime != "'static" && !declared.contains(lifetime) {
                    self.error("SAQ1004", format!("undeclared lifetime `{lifetime}`"), span);
                }
                self.validate_type_lifetimes(inner, declared, span);
            }
            Type::Ref { inner, .. } | Type::Pointer { inner, .. } | Type::Slice(inner, _) => {
                self.validate_type_lifetimes(inner, declared, span)
            }
            Type::Array { element, .. } => self.validate_type_lifetimes(element, declared, span),
            Type::Tuple(types, _) => {
                for ty in types {
                    self.validate_type_lifetimes(ty, declared, span);
                }
            }
            Type::Fn {
                for_lifetimes,
                params,
                ret,
                ..
            } => {
                let mut local = declared.clone();
                let mut seen = BTreeSet::new();
                for lifetime in for_lifetimes {
                    if !seen.insert(lifetime.clone()) {
                        self.error(
                            "SAQ1004",
                            format!("duplicate higher-ranked lifetime `{lifetime}`"),
                            span,
                        );
                    }
                    if declared.contains(lifetime) {
                        self.error(
                            "SAQ1004",
                            format!(
                                "higher-ranked lifetime `{lifetime}` shadows an outer lifetime"
                            ),
                            span,
                        );
                    }
                    local.insert(lifetime.clone());
                }
                for param in params {
                    self.validate_type_lifetimes(param, &local, span);
                }
                if let Some(ret) = ret {
                    self.validate_type_lifetimes(ret, &local, span);
                }
            }
            Type::Path(path) => {
                for arg in &path.args {
                    self.validate_type_lifetimes(arg, declared, span);
                }
            }
            Type::Dyn { bounds, .. } => {
                for bound in bounds {
                    for arg in &bound.path.args {
                        self.validate_type_lifetimes(arg, declared, span);
                    }
                    for binding in &bound.bindings {
                        for arg in &binding.args {
                            self.validate_type_lifetimes(arg, declared, span);
                        }
                    }
                }
            }
            Type::Unit(_) | Type::Never(_) | Type::Infer(_) => {}
        }
    }

    fn current_generics(&self) -> Vec<String> {
        self.current
            .as_ref()
            .map(|current| current.generic_params.clone())
            .unwrap_or_default()
    }

    fn trait_method_signature(&self, param: &str, method: &str) -> Option<(String, FnSig)> {
        let bounds = self
            .current
            .as_ref()
            .and_then(|current| current.generic_bounds.get(param))?
            .clone();
        for bound in bounds {
            if let Some(signature) = self
                .trait_methods
                .get(&bound)
                .and_then(|methods| methods.get(method))
            {
                return Some((bound, signature.clone()));
            }
        }
        None
    }

    fn trait_object_safety(&self, trait_name: &str) -> Result<(), String> {
        let mut visited = BTreeSet::new();
        self.trait_object_safety_inner(trait_name, &mut visited)
    }

    fn trait_object_safety_inner(
        &self,
        trait_name: &str,
        visited: &mut BTreeSet<String>,
    ) -> Result<(), String> {
        if !visited.insert(trait_name.to_string()) {
            return Ok(());
        }
        let methods = self
            .trait_methods
            .get(trait_name)
            .cloned()
            .unwrap_or_default();
        for (method_name, signature) in methods {
            if !signature.generic_params.is_empty() {
                return Err(format!("method `{method_name}` is generic"));
            }
            let Some(receiver) = signature.params.first() else {
                return Err(format!("method `{method_name}` has no receiver"));
            };
            if !matches!(receiver, Ty::Ref { .. }) {
                return Err(format!("method `{method_name}` takes `self` by value"));
            }
            if signature.params.iter().skip(1).any(contains_self) || contains_self(&signature.ret) {
                return Err(format!(
                    "method `{method_name}` mentions `Self` outside the receiver"
                ));
            }
        }
        if let Some(supertraits) = self.trait_supertraits.get(trait_name).cloned() {
            for supertrait in supertraits {
                if supertrait != trait_name {
                    self.trait_object_safety_inner(&supertrait, visited)?;
                }
            }
        }
        Ok(())
    }

    fn type_implements_dyn(&self, trait_name: &str, ty: &Ty) -> bool {
        match ty {
            Ty::Struct(name) | Ty::Generic(name, _) => {
                self.trait_impls
                    .contains(&format!("{trait_name}|{}", ty.display()))
                    || self.trait_impls.contains(&format!("{trait_name}|{name}"))
            }
            _ => false,
        }
    }

    fn retype_int_literal(&mut self, value: &mut TypedExpr, expected: &Ty) {
        if !expected.is_integer() || value.ty == *expected {
            return;
        }
        let TypedExprKind::Int(bits) = value.kind else {
            return;
        };
        let source_unsigned = matches!(value.ty, Ty::U128);
        if !int_bits_fit(bits, expected, source_unsigned) {
            let display = if source_unsigned {
                (bits as u128).to_string()
            } else {
                bits.to_string()
            };
            self.error(
                "SAQ1004",
                format!(
                    "integer literal `{display}` does not fit in `{}`",
                    expected.display()
                ),
                value.span,
            );
        }
        value.ty = expected.clone();
    }

    fn check_negative_int_literal(
        &mut self,
        raw: &str,
        expected: Option<&Ty>,
        span: Span,
    ) -> TypedExpr {
        let Some(magnitude) = parse_int_literal_u128(raw) else {
            self.error(
                "SAQ1004",
                format!("integer literal `-{raw}` does not fit in 128 bits"),
                span,
            );
            return TypedExpr::new(TypedExprKind::Int(0), Ty::Error, span);
        };
        let ty = match expected {
            Some(ty) if ty.is_integer() => ty.clone(),
            _ => Ty::I32,
        };
        if !negative_int_literal_fits(magnitude, &ty) {
            self.error(
                "SAQ1004",
                format!(
                    "integer literal `-{magnitude}` does not fit in `{}`",
                    ty.display()
                ),
                span,
            );
            return TypedExpr::new(TypedExprKind::Int(0), ty, span);
        }
        let bits = if magnitude == (i128::MAX as u128) + 1 {
            i128::MIN
        } else {
            -(magnitude as i128)
        };
        TypedExpr::new(TypedExprKind::Int(bits), ty, span)
    }

    fn coerce_to(&mut self, value: TypedExpr, expected: &Ty) -> TypedExpr {
        let mut value = value;
        if matches!(value.kind, TypedExprKind::Int(_)) && expected.is_integer() {
            self.retype_int_literal(&mut value, expected);
        }
        if value.ty == *expected {
            return value;
        }
        if let (
            Ty::Ref {
                mutable: expected_mut,
                inner: expected_inner,
                ..
            },
            Ty::Ref {
                mutable: value_mut,
                inner: value_inner,
                ..
            },
        ) = (expected, &value.ty)
        {
            if let Ty::Dyn {
                traits: expected_traits,
                bindings: expected_bindings,
            } = expected_inner.as_ref()
            {
                if !*expected_mut || *value_mut {
                    let traits: Vec<String> = expected_traits.iter().cloned().collect();
                    match value_inner.as_ref() {
                        Ty::Dyn {
                            traits: source_traits,
                            bindings: source_bindings,
                        } => {
                            let source_traits = self.expanded_traits(source_traits);
                            if expected_traits.is_subset(&source_traits) {
                                for (key, expected_binding) in expected_bindings {
                                    match source_bindings.get(key) {
                                        Some(actual)
                                            if compatible(&expected_binding.ty, &actual.ty) => {}
                                        Some(actual) => self.error(
                                            "SAQ1025",
                                            format!(
                                                "upcast binding for `{key}` expects `{}`, found `{}`",
                                                expected_binding.ty.display(),
                                                actual.ty.display()
                                            ),
                                            value.span,
                                        ),
                                        None => self.error(
                                            "SAQ1026",
                                            format!(
                                                "cannot upcast `{}` to `{}`: missing associated type binding `{key}`",
                                                value.ty.display(),
                                                expected.display()
                                            ),
                                            value.span,
                                        ),
                                    }
                                }
                                let span = value.span;
                                return TypedExpr::new(
                                    TypedExprKind::DynCoerce {
                                        expr: Box::new(value),
                                        traits,
                                    },
                                    expected.clone(),
                                    span,
                                );
                            }
                            self.error(
                                "SAQ1025",
                                format!(
                                    "cannot upcast `{}` to `{}`: target traits are not a subset",
                                    value.ty.display(),
                                    expected.display()
                                ),
                                value.span,
                            );
                        }
                        concrete if matches!(concrete, Ty::Struct(_) | Ty::Generic(_, _)) => {
                            let required = self.expanded_traits(expected_traits);
                            let missing: Vec<&String> = required
                                .iter()
                                .filter(|trait_name| {
                                    !self.type_implements_dyn(trait_name, concrete)
                                })
                                .collect();
                            if missing.is_empty() {
                                for (key, expected_binding) in expected_bindings {
                                    let Some((trait_name, assoc)) = key.split_once("::") else {
                                        continue;
                                    };
                                    let assoc_name = assoc.split('<').next().unwrap_or(assoc);
                                    match self.lookup_assoc_for(
                                        trait_name,
                                        concrete,
                                        assoc_name,
                                        &expected_binding.args,
                                    ) {
                                        Some(actual)
                                            if compatible(&expected_binding.ty, &actual) => {}
                                        Some(actual) => self.error(
                                            "SAQ1025",
                                            format!(
                                                "binding `{key}` expects `{}`, but `{}` defines `{}`",
                                                expected_binding.ty.display(),
                                                concrete.display(),
                                                actual.display()
                                            ),
                                            value.span,
                                        ),
                                        None => self.error(
                                            "SAQ1026",
                                            format!(
                                                "`{}` does not define associated type `{key}`",
                                                concrete.display()
                                            ),
                                            value.span,
                                        ),
                                    }
                                }
                                let span = value.span;
                                return TypedExpr::new(
                                    TypedExprKind::DynCoerce {
                                        expr: Box::new(value),
                                        traits,
                                    },
                                    expected.clone(),
                                    span,
                                );
                            }
                            self.error(
                                "SAQ1018",
                                format!(
                                    "type `{}` does not implement {} for dynamic dispatch",
                                    concrete.display(),
                                    missing
                                        .iter()
                                        .map(|name| format!("trait `{name}`"))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                ),
                                value.span,
                            );
                            let span = value.span;
                            return TypedExpr::new(
                                TypedExprKind::DynCoerce {
                                    expr: Box::new(value),
                                    traits,
                                },
                                expected.clone(),
                                span,
                            );
                        }
                        _ => {}
                    }
                }
            }
        }
        value
    }

    fn lookup_assoc_for(
        &self,
        trait_name: &str,
        self_ty: &Ty,
        assoc: &str,
        args: &[Ty],
    ) -> Option<Ty> {
        let head = match self_ty {
            Ty::Generic(name, _) => Some(name.as_str()),
            _ => None,
        };
        for (key, binding) in &self.assoc_impls {
            let Some((key_trait, pattern_name)) = key.split_once('|') else {
                continue;
            };
            if key_trait != trait_name {
                continue;
            }
            let mut substitution = BTreeMap::new();
            if pattern_name == self_ty.display() {
                // exact impl
            } else if head == Some(pattern_name) {
                unify_pattern(&binding.pattern, self_ty, &mut substitution);
            } else {
                continue;
            }
            if let Some(ty) = binding.types.get(assoc) {
                if args.is_empty() {
                    return Some(substitute(ty, &substitution));
                }
            }
            if let Some(template) = binding.templates.get(assoc) {
                if template.params.len() == args.len() {
                    let mut substitution = substitution.clone();
                    for (param, arg) in template.params.iter().zip(args) {
                        substitution.insert(param.clone(), arg.clone());
                    }
                    return Some(substitute(&template.ty, &substitution));
                }
            }
        }
        None
    }

    fn extend_assoc_substitution(
        &mut self,
        bounds: &BTreeMap<String, Vec<String>>,
        substitution: &mut BTreeMap<String, Ty>,
        span: Span,
    ) {
        let snapshot = substitution.clone();
        for (param, concrete) in snapshot {
            if matches!(concrete, Ty::Param(_) | Ty::Error) {
                continue;
            }
            let Some(traits) = bounds.get(&param) else {
                continue;
            };
            for trait_name in traits {
                let Some(names) = self.trait_assoc_types.get(trait_name).cloned() else {
                    continue;
                };
                for name in names {
                    let key = format!("{param}::{name}");
                    if substitution.contains_key(&key) {
                        continue;
                    }
                    if self
                        .assoc_impls
                        .keys()
                        .any(|impl_key| impl_key.starts_with(&format!("{trait_name}|")))
                    {
                        let resolved = self.resolve_assoc_type(concrete.clone(), &name, &[], span);
                        if !resolved.is_error() {
                            substitution.insert(key, resolved);
                        }
                    }
                }
            }
        }
    }

    fn check_bounds(&mut self, concrete: &Ty, bounds: &[String], span: Span) {
        if concrete.is_error() {
            return;
        }
        for bound in bounds {
            if let Ty::Param(name) = concrete {
                let satisfied = self
                    .current
                    .as_ref()
                    .and_then(|current| current.generic_bounds.get(name))
                    .map(|available| available.iter().any(|candidate| candidate == bound))
                    .unwrap_or(false);
                if !satisfied {
                    self.error(
                        "SAQ1018",
                        format!("type parameter `{name}` does not satisfy trait bound `{bound}`"),
                        span,
                    );
                }
            } else if bound == "Send" {
                if !self.is_send(concrete) {
                    self.error(
                        "SAQ1018",
                        format!(
                            "type `{}` does not implement trait `Send`",
                            concrete.display()
                        ),
                        span,
                    );
                }
            } else if bound == "Sync" {
                if !self.is_sync(concrete) {
                    self.error(
                        "SAQ1018",
                        format!(
                            "type `{}` does not implement trait `Sync`",
                            concrete.display()
                        ),
                        span,
                    );
                }
            } else {
                let exact = format!("{bound}|{}", type_key(concrete));
                let head = match concrete {
                    Ty::Generic(name, _) => Some(format!("{bound}|{name}")),
                    _ => None,
                };
                let satisfied = self.trait_impls.contains(&exact)
                    || head
                        .as_ref()
                        .map(|key| self.trait_impls.contains(key))
                        .unwrap_or(false);
                if !satisfied {
                    self.error(
                        "SAQ1018",
                        format!(
                            "type `{}` does not implement trait `{bound}`",
                            concrete.display()
                        ),
                        span,
                    );
                }
            }
        }
    }

    fn require_process_effect(&mut self, span: Span) {
        if self
            .handled_effects
            .iter()
            .any(|handled| handled.contains("Process"))
        {
            return;
        }
        let missing = self
            .current
            .as_ref()
            .is_some_and(|current| !current.declared_effects.contains("Process"));
        if let Some(current) = &mut self.current {
            current.inferred_effects.insert("Process".to_string());
        }
        if missing && !self.process_effect_reported {
            self.process_effect_reported = true;
            self.error(
                "SAQ1035",
                "process operations require `!{Process}` on the enclosing function".to_string(),
                span,
            );
        }
    }

    fn record_effects(&mut self, effects: &BTreeSet<String>, span: Span) {
        let mut missing = Vec::new();
        let mut process_missing = false;
        if let Some(current) = &mut self.current {
            for effect in effects {
                if self
                    .handled_effects
                    .iter()
                    .any(|handled| handled.contains(effect))
                {
                    continue;
                }
                current.inferred_effects.insert(effect.clone());
                let must_declare = current.is_public || effect == "Process";
                if must_declare && !current.declared_effects.contains(effect) {
                    if effect == "Process" {
                        process_missing = true;
                    } else {
                        missing.push(effect.clone());
                    }
                }
            }
        }
        if process_missing && !self.process_effect_reported {
            self.process_effect_reported = true;
            self.error(
                "SAQ1035",
                "process operations require `!{Process}` on the enclosing function".to_string(),
                span,
            );
        }
        for effect in missing {
            self.error(
                "SAQ1012",
                format!("effect `{effect}` is not declared by this public function"),
                span,
            );
        }
    }

    fn add_local(&mut self, name: &str, ty: Ty, mutable: bool) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(LocalInfo {
            id,
            name: name.to_string(),
            ty,
            mutable,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), id);
        }
        id
    }

    fn lookup_local(&self, name: &str) -> Option<LocalId> {
        for scope in self.scopes.iter().rev() {
            if let Some(id) = scope.get(name) {
                return Some(*id);
            }
        }
        None
    }

    fn local_ty(&self, id: LocalId) -> Ty {
        self.locals
            .get(id.0 as usize)
            .map(|local| local.ty.clone())
            .unwrap_or(Ty::Error)
    }

    fn is_place(&self, expr: &TypedExpr) -> bool {
        matches!(
            expr.kind,
            TypedExprKind::Local(_)
                | TypedExprKind::Field { .. }
                | TypedExprKind::Index { .. }
                | TypedExprKind::Unary {
                    op: UnOp::Deref,
                    ..
                }
        )
    }

    fn is_mutable_place(&self, expr: &TypedExpr) -> bool {
        match &expr.kind {
            TypedExprKind::Local(id) => self
                .locals
                .get(id.0 as usize)
                .map(|local| local.mutable)
                .unwrap_or(false),
            TypedExprKind::Field { base, .. } => {
                matches!(
                    base.ty,
                    Ty::Ref { mutable: true, .. } | Ty::Ptr { mutable: true, .. }
                ) || self.is_mutable_place(base)
            }
            TypedExprKind::Index { base, .. } => {
                self.slice_element(&base.ty).is_none() && self.is_mutable_place(base)
            }
            TypedExprKind::Unary {
                op: UnOp::Deref,
                expr,
            } => {
                matches!(expr.ty, Ty::Ref { mutable: true, .. })
            }
            _ => false,
        }
    }

    fn error(&mut self, code: &str, message: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span));
    }
}

fn collect_self_gat_projections(ty: &Ty, out: &mut BTreeSet<String>) {
    match ty {
        Ty::Param(name) => {
            if let Some(projection) = name.strip_prefix("Self::") {
                if projection.contains('<') {
                    out.insert(projection.to_string());
                }
            }
        }
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Array(inner, _) | Ty::Task(inner) => {
            collect_self_gat_projections(inner, out);
        }
        Ty::Fn { params, ret } => {
            for param in params {
                collect_self_gat_projections(param, out);
            }
            collect_self_gat_projections(ret, out);
        }
        Ty::Generic(_, args) => {
            for arg in args {
                collect_self_gat_projections(arg, out);
            }
        }
        Ty::Dyn { bindings, .. } => {
            for binding in bindings.values() {
                collect_self_gat_projections(&binding.ty, out);
            }
        }
        _ => {}
    }
}

fn contains_self(ty: &Ty) -> bool {
    match ty {
        Ty::Param(name) => name == "Self",
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Array(inner, _) => contains_self(inner),
        Ty::Fn { params, ret } => params.iter().any(contains_self) || contains_self(ret),
        Ty::Generic(_, args) => args.iter().any(contains_self),
        _ => false,
    }
}

fn fingerprint<T: Serialize>(value: &T) -> ContentHash {
    ContentHash::new(hash_canonical_json(value).expect("world fingerprint must serialize"))
}

fn typed_signature_fingerprint(function: &TypedFunction) -> ContentHash {
    fingerprint(&(
        &function.module,
        &function.name,
        &function.params,
        &function.ret,
        &function.effects,
        &function.generic_params,
        &function.generic_bounds,
        function.is_async,
        function.is_public,
    ))
}

fn presence_fingerprint(key: &str) -> ContentHash {
    ContentHash::new(hash_str(&format!("present:{key}")))
}

#[derive(Default)]
struct DependencyKeys {
    world: BTreeSet<String>,
    types: BTreeSet<String>,
    traits: BTreeSet<String>,
    effects: BTreeSet<String>,
}

impl DependencyKeys {
    fn add_trait(&mut self, name: &str) {
        self.traits.insert(name.to_string());
        self.world.insert(format!("trait:{name}"));
    }

    fn add_effect(&mut self, name: &str) {
        self.effects.insert(name.to_string());
        self.world.insert(format!("effect:{name}"));
    }

    fn add_type_name(&mut self, name: &str) {
        self.types.insert(name.to_string());
        self.world.insert(format!("type:{name}"));
    }

    fn add_ty(&mut self, ty: &Ty) {
        self.types.insert(ty.display());
        match ty {
            Ty::Struct(name) | Ty::Enum(name) => self.add_type_name(name),
            Ty::Generic(name, args) => {
                self.add_type_name(name);
                for arg in args {
                    self.add_ty(arg);
                }
            }
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Array(inner, _) => {
                self.add_ty(inner);
            }
            Ty::Task(inner) => self.add_ty(inner),
            Ty::Fn { params, ret } => {
                for param in params {
                    self.add_ty(param);
                }
                self.add_ty(ret);
            }
            Ty::Dyn { traits, bindings } => {
                for name in traits {
                    self.add_trait(name);
                }
                for binding in bindings.values() {
                    self.add_ty(&binding.ty);
                    for arg in &binding.args {
                        self.add_ty(arg);
                    }
                }
            }
            Ty::Unit
            | Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::I128
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::U128
            | Ty::Usize
            | Ty::Isize
            | Ty::F32
            | Ty::F64
            | Ty::Char
            | Ty::String
            | Ty::Str
            | Ty::Param(_)
            | Ty::Never
            | Ty::Error => {}
        }
    }

    fn add_signature(&mut self, params: &[Ty], ret: &Ty, bounds: &BTreeMap<String, Vec<String>>) {
        for param in params {
            self.add_ty(param);
        }
        self.add_ty(ret);
        for values in bounds.values() {
            for bound in values {
                self.add_trait(bound);
            }
        }
    }

    fn add_call(&mut self, checker: &TypeChecker, module: &str, function: &str) {
        if module.is_empty() && function.matches("::").count() == 2 {
            if let Some(trait_name) = function.split("::").nth(1) {
                self.add_trait(trait_name);
            }
        } else if function.contains("::") {
            self.world.insert(format!("method:{module}:{function}"));
            if let Some((type_name, _)) = function.split_once("::") {
                self.add_type_name(type_name.split('<').next().unwrap_or(type_name));
            }
        } else {
            self.world.insert(format!("fn:{module}:{function}"));
        }

        if let Some(signature) = checker.functions.get(function) {
            self.add_signature(&signature.params, &signature.ret, &signature.generic_bounds);
        }
        if let Some((_, signature)) = checker.method_defs.get(function) {
            self.add_signature(&signature.params, &signature.ret, &signature.generic_bounds);
        }
        if let Some(signature) = checker.external_methods.get(function) {
            self.add_signature(&signature.params, &signature.ret, &signature.generic_bounds);
        }
        if let Some(signature) = checker.externals.generic_functions.get(function) {
            self.add_signature(
                &signature
                    .params
                    .iter()
                    .map(|param| param.ty.clone())
                    .collect::<Vec<_>>(),
                &signature.ret,
                &signature.generic_bounds,
            );
        }
        if let Some(signature) = checker.externals.generic_methods.get(function) {
            self.add_signature(
                &signature
                    .params
                    .iter()
                    .map(|param| param.ty.clone())
                    .collect::<Vec<_>>(),
                &signature.ret,
                &signature.generic_bounds,
            );
        }
    }

    fn expand_impls(
        &mut self,
        trait_impls: &BTreeSet<String>,
        effect_impls: &BTreeSet<String>,
        assoc_impls: &BTreeMap<String, AssocImpl>,
    ) {
        for key in trait_impls {
            let Some((trait_name, self_ty)) = key.split_once('|') else {
                continue;
            };
            if self.traits.contains(trait_name) || self.type_matches(self_ty) {
                self.world.insert(format!("trait-impl:{key}"));
            }
        }
        for key in effect_impls {
            let Some((effect, self_ty)) = key.split_once('|') else {
                continue;
            };
            if self.effects.contains(effect) || self.type_matches(self_ty) {
                self.world.insert(format!("effect-impl:{key}"));
            }
        }
        for key in assoc_impls.keys() {
            let Some((trait_name, self_ty)) = key.split_once('|') else {
                continue;
            };
            if self.traits.contains(trait_name) || self.type_matches(self_ty) {
                self.world.insert(format!("assoc-impl:{key}"));
            }
        }
    }

    fn type_matches(&self, impl_ty: &str) -> bool {
        self.types
            .iter()
            .any(|ty| ty == impl_ty || ty.split('<').next().is_some_and(|head| head == impl_ty))
    }

    fn add_block(&mut self, block: &TypedBlock, checker: &TypeChecker) {
        self.add_ty(&block.ty);
        for stmt in &block.stmts {
            self.add_stmt(stmt, checker);
        }
        if let Some(tail) = &block.tail {
            self.add_expr(tail, checker);
        }
    }

    fn add_stmt(&mut self, stmt: &TypedStmt, checker: &TypeChecker) {
        match stmt {
            TypedStmt::Let { init, .. } => {
                if let Some(init) = init {
                    self.add_expr(init, checker);
                }
            }
            TypedStmt::Expr(expr) => self.add_expr(expr, checker),
            TypedStmt::While { cond, body, .. } => {
                self.add_expr(cond, checker);
                self.add_block(body, checker);
            }
            TypedStmt::Loop { body, .. } => self.add_block(body, checker),
            TypedStmt::For { iter, body, .. } => {
                self.add_expr(iter, checker);
                self.add_block(body, checker);
            }
            TypedStmt::Return(value, _) => {
                if let Some(value) = value {
                    self.add_expr(value, checker);
                }
            }
            TypedStmt::Break(_) | TypedStmt::Continue(_) => {}
        }
    }

    fn add_expr(&mut self, expr: &TypedExpr, checker: &TypeChecker) {
        self.add_ty(&expr.ty);
        match &expr.kind {
            TypedExprKind::Call {
                module,
                function,
                args,
                type_args,
            } => {
                self.add_call(checker, module, function);
                for ty in type_args {
                    self.add_ty(ty);
                }
                for arg in args {
                    self.add_expr(arg, checker);
                }
            }
            TypedExprKind::GenericFunction {
                module,
                name,
                type_args,
            } => {
                self.add_call(checker, module, name);
                for ty in type_args {
                    self.add_ty(ty);
                }
            }
            TypedExprKind::IndirectCall { callee, args } => {
                self.add_expr(callee, checker);
                for arg in args {
                    self.add_expr(arg, checker);
                }
            }
            TypedExprKind::DynamicCall {
                trait_name,
                receiver,
                args,
                ..
            } => {
                self.add_trait(trait_name);
                self.add_expr(receiver, checker);
                for arg in args {
                    self.add_expr(arg, checker);
                }
            }
            TypedExprKind::DynCoerce { expr, traits } => {
                for trait_name in traits {
                    self.add_trait(trait_name);
                }
                self.add_expr(expr, checker);
            }
            TypedExprKind::EffectCall { effect, args, .. } => {
                self.add_effect(effect);
                for arg in args {
                    self.add_expr(arg, checker);
                }
            }
            TypedExprKind::SpawnTask { call, result_ty } => {
                self.add_ty(result_ty);
                self.add_expr(call, checker);
            }
            TypedExprKind::CancelTask { task } => self.add_expr(task, checker),
            TypedExprKind::Resume { value } => self.add_expr(value, checker),
            TypedExprKind::Catch { body, handler, .. } => {
                self.add_block(body, checker);
                self.add_block(handler, checker);
            }
            TypedExprKind::HandleEffect {
                effect,
                handler,
                body,
            } => {
                self.add_effect(effect);
                self.add_expr(handler, checker);
                self.add_block(body, checker);
            }
            TypedExprKind::Builtin { args, .. } => {
                for arg in args {
                    self.add_expr(arg, checker);
                }
            }
            TypedExprKind::Binary { lhs, rhs, .. } => {
                self.add_expr(lhs, checker);
                self.add_expr(rhs, checker);
            }
            TypedExprKind::Unary { expr, .. }
            | TypedExprKind::Cast { expr }
            | TypedExprKind::Await { expr }
            | TypedExprKind::Try { expr, .. } => self.add_expr(expr, checker),
            TypedExprKind::Assign { target, value } => {
                self.add_expr(target, checker);
                self.add_expr(value, checker);
            }
            TypedExprKind::Field { base, .. } => self.add_expr(base, checker),
            TypedExprKind::Index { base, index } => {
                self.add_expr(base, checker);
                self.add_expr(index, checker);
            }
            TypedExprKind::Array(items) => {
                for item in items {
                    self.add_expr(item, checker);
                }
            }
            TypedExprKind::StructInit {
                name,
                type_args,
                fields,
            } => {
                self.add_type_name(name);
                for ty in type_args {
                    self.add_ty(ty);
                }
                for (_, value) in fields {
                    self.add_expr(value, checker);
                }
            }
            TypedExprKind::EnumInit {
                enum_name,
                type_args,
                fields,
                ..
            } => {
                self.add_type_name(enum_name);
                for ty in type_args {
                    self.add_ty(ty);
                }
                for value in fields {
                    self.add_expr(value, checker);
                }
            }
            TypedExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                self.add_expr(cond, checker);
                self.add_block(then_block, checker);
                if let Some(else_branch) = else_branch {
                    self.add_expr(else_branch, checker);
                }
            }
            TypedExprKind::Match { scrutinee, arms } => {
                self.add_expr(scrutinee, checker);
                for arm in arms {
                    self.add_pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.add_expr(guard, checker);
                    }
                    self.add_expr(&arm.body, checker);
                }
            }
            TypedExprKind::Block(block)
            | TypedExprKind::Scope { block }
            | TypedExprKind::Process { block } => self.add_block(block, checker),
            TypedExprKind::Return(value) => {
                if let Some(value) = value {
                    self.add_expr(value, checker);
                }
            }
            TypedExprKind::Function(name) => {
                if name.contains("::") {
                    self.world
                        .insert(format!("method:{}:{name}", checker.module_name));
                } else {
                    self.world
                        .insert(format!("fn:{}:{name}", checker.module_name));
                }
                for key in checker.world.keys() {
                    if key.ends_with(&format!(":{name}")) {
                        self.world.insert(key.clone());
                    }
                }
            }
            TypedExprKind::Unit
            | TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Char(_)
            | TypedExprKind::Str(_)
            | TypedExprKind::Local(_)
            | TypedExprKind::Break
            | TypedExprKind::Continue
            | TypedExprKind::Error => {}
        }
    }

    fn add_pattern(&mut self, pattern: &TypedPattern) {
        match pattern {
            TypedPattern::EnumVariant {
                enum_name, fields, ..
            } => {
                self.add_type_name(enum_name);
                for field in fields {
                    self.add_pattern(field);
                }
            }
            TypedPattern::Struct { name, fields } => {
                self.add_type_name(name);
                for (_, field) in fields {
                    self.add_pattern(field);
                }
            }
            TypedPattern::Or(alternatives) => {
                for alternative in alternatives {
                    self.add_pattern(alternative);
                }
            }
            TypedPattern::Wildcard
            | TypedPattern::Int(_)
            | TypedPattern::Bool(_)
            | TypedPattern::Binding(_) => {}
        }
    }
}

fn block_uses_resume(block: &Block) -> bool {
    block.stmts.iter().any(stmt_uses_resume)
}

fn stmt_uses_resume(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let(stmt) => stmt.init.as_ref().is_some_and(expr_uses_resume),
        Stmt::Expr { expr, .. } => expr_uses_resume(expr),
        Stmt::Return(value, _) => value.as_ref().is_some_and(expr_uses_resume),
        Stmt::Break(_) => false,
        Stmt::Continue(_) => false,
        Stmt::Item(Item::Fn(function)) => function.body.as_ref().is_some_and(block_uses_resume),
        Stmt::Item(_) => false,
    }
}

fn expr_uses_resume(expr: &Expr) -> bool {
    match expr {
        Expr::Literal(_) | Expr::Path(_) => false,
        Expr::Call { callee, args, .. } => {
            matches!(
                callee.as_ref(),
                Expr::Path(path)
                    if path.segments.len() == 1 && path.segments[0].name == "resume"
            ) || expr_uses_resume(callee)
                || args.iter().any(expr_uses_resume)
        }
        Expr::Binary { lhs, rhs, .. } => expr_uses_resume(lhs) || expr_uses_resume(rhs),
        Expr::Unary { expr, .. }
        | Expr::Await { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Paren(expr, _) => expr_uses_resume(expr),
        Expr::Closure { body, .. } => expr_uses_resume(body),
        Expr::Assign { target, value, .. } => expr_uses_resume(target) || expr_uses_resume(value),
        Expr::Field { base, .. } => expr_uses_resume(base),
        Expr::Index { base, index, .. } => expr_uses_resume(base) || expr_uses_resume(index),
        Expr::StructInit { fields, .. } => {
            fields.iter().any(|field| expr_uses_resume(&field.value))
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            expr_uses_resume(cond)
                || block_uses_resume(then_branch)
                || else_branch
                    .as_ref()
                    .is_some_and(|branch| expr_uses_resume(branch))
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_uses_resume(scrutinee)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(expr_uses_resume) || expr_uses_resume(&arm.body)
                })
        }
        Expr::While { cond, body, .. } => expr_uses_resume(cond) || block_uses_resume(body),
        Expr::Loop { body, .. } => block_uses_resume(body),
        Expr::For { iter, body, .. } => expr_uses_resume(iter) || block_uses_resume(body),
        Expr::Handle { body, handler, .. } => block_uses_resume(body) || expr_uses_resume(handler),
        Expr::Catch { body, handler, .. } => block_uses_resume(body) || block_uses_resume(handler),
        Expr::Block(block)
        | Expr::UnsafeBlock { block, .. }
        | Expr::AsyncBlock { block, .. }
        | Expr::Scope { block, .. }
        | Expr::Process { block, .. } => block_uses_resume(block),
        Expr::Return(value, _) => value.as_ref().is_some_and(|value| expr_uses_resume(value)),
        Expr::Break(value, _) => value.as_ref().is_some_and(|value| expr_uses_resume(value)),
        Expr::Tuple(items, _) | Expr::Array { items, .. } => items.iter().any(expr_uses_resume),
        Expr::Range { start, end, .. } => {
            start.as_ref().is_some_and(|value| expr_uses_resume(value))
                || end.as_ref().is_some_and(|value| expr_uses_resume(value))
        }
        Expr::Continue(_) => false,
    }
}

fn block_has_async_block(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_async_block)
}

fn stmt_has_async_block(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let(stmt) => stmt.init.as_ref().is_some_and(expr_has_async_block),
        Stmt::Expr { expr, .. } => expr_has_async_block(expr),
        Stmt::Return(value, _) => value.as_ref().is_some_and(expr_has_async_block),
        Stmt::Break(_) | Stmt::Continue(_) => false,
        Stmt::Item(Item::Fn(function)) => {
            let _ = function;
            false
        }
        Stmt::Item(_) => false,
    }
}

fn expr_has_async_block(expr: &Expr) -> bool {
    match expr {
        Expr::AsyncBlock { .. } => true,
        Expr::Closure { .. } => false,
        Expr::Literal(_) | Expr::Path(_) => false,
        Expr::Call { callee, args, .. } => {
            expr_has_async_block(callee) || args.iter().any(expr_has_async_block)
        }
        Expr::Binary { lhs, rhs, .. } => expr_has_async_block(lhs) || expr_has_async_block(rhs),
        Expr::Unary { expr, .. }
        | Expr::Await { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Paren(expr, _) => expr_has_async_block(expr),
        Expr::Assign { target, value, .. } => {
            expr_has_async_block(target) || expr_has_async_block(value)
        }
        Expr::Field { base, .. } => expr_has_async_block(base),
        Expr::Index { base, index, .. } => {
            expr_has_async_block(base) || expr_has_async_block(index)
        }
        Expr::StructInit { fields, .. } => fields
            .iter()
            .any(|field| expr_has_async_block(&field.value)),
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            expr_has_async_block(cond)
                || block_has_async_block(then_branch)
                || else_branch
                    .as_ref()
                    .is_some_and(|branch| expr_has_async_block(branch))
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_has_async_block(scrutinee)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(expr_has_async_block)
                        || expr_has_async_block(&arm.body)
                })
        }
        Expr::While { cond, body, .. } => expr_has_async_block(cond) || block_has_async_block(body),
        Expr::Loop { body, .. } => block_has_async_block(body),
        Expr::For { iter, body, .. } => expr_has_async_block(iter) || block_has_async_block(body),
        Expr::Handle { body, handler, .. } => {
            block_has_async_block(body) || expr_has_async_block(handler)
        }
        Expr::Catch { body, handler, .. } => {
            block_has_async_block(body) || block_has_async_block(handler)
        }
        Expr::Block(block)
        | Expr::UnsafeBlock { block, .. }
        | Expr::Scope { block, .. }
        | Expr::Process { block, .. } => block_has_async_block(block),
        Expr::Return(value, _) => value.as_ref().is_some_and(|v| expr_has_async_block(v)),
        Expr::Break(value, _) => value.as_ref().is_some_and(|v| expr_has_async_block(v)),
        Expr::Tuple(items, _) | Expr::Array { items, .. } => items.iter().any(expr_has_async_block),
        Expr::Range { start, end, .. } => {
            start.as_ref().is_some_and(|v| expr_has_async_block(v))
                || end.as_ref().is_some_and(|v| expr_has_async_block(v))
        }
        Expr::Continue(_) => false,
    }
}

fn collect_typed_block_locals(block: &TypedBlock, out: &mut BTreeSet<LocalId>) {
    for stmt in &block.stmts {
        collect_typed_stmt_locals(stmt, out);
    }
    if let Some(tail) = &block.tail {
        collect_typed_expr_locals(tail, out);
    }
}

fn collect_typed_stmt_locals(stmt: &TypedStmt, out: &mut BTreeSet<LocalId>) {
    match stmt {
        TypedStmt::Let { local, init, .. } => {
            out.insert(*local);
            if let Some(init) = init {
                collect_typed_expr_locals(init, out);
            }
        }
        TypedStmt::Expr(expr) => collect_typed_expr_locals(expr, out),
        TypedStmt::While { cond, body, .. } => {
            collect_typed_expr_locals(cond, out);
            collect_typed_block_locals(body, out);
        }
        TypedStmt::Loop { body, .. } => collect_typed_block_locals(body, out),
        TypedStmt::For {
            local, iter, body, ..
        } => {
            out.insert(*local);
            collect_typed_expr_locals(iter, out);
            collect_typed_block_locals(body, out);
        }
        TypedStmt::Return(value, _) => {
            if let Some(value) = value {
                collect_typed_expr_locals(value, out);
            }
        }
        TypedStmt::Break(_) | TypedStmt::Continue(_) => {}
    }
}

fn collect_typed_pattern_locals(pattern: &TypedPattern, out: &mut BTreeSet<LocalId>) {
    match pattern {
        TypedPattern::Binding(id) => {
            out.insert(*id);
        }
        TypedPattern::EnumVariant { fields, .. } => {
            for field in fields {
                collect_typed_pattern_locals(field, out);
            }
        }
        TypedPattern::Struct { fields, .. } => {
            for (_, field) in fields {
                collect_typed_pattern_locals(field, out);
            }
        }
        TypedPattern::Or(alternatives) => {
            for alternative in alternatives {
                collect_typed_pattern_locals(alternative, out);
            }
        }
        TypedPattern::Wildcard | TypedPattern::Int(_) | TypedPattern::Bool(_) => {}
    }
}

fn collect_typed_expr_locals(expr: &TypedExpr, out: &mut BTreeSet<LocalId>) {
    match &expr.kind {
        TypedExprKind::Local(id) => {
            out.insert(*id);
        }
        TypedExprKind::Call { args, .. }
        | TypedExprKind::Builtin { args, .. }
        | TypedExprKind::EffectCall { args, .. } => {
            for arg in args {
                collect_typed_expr_locals(arg, out);
            }
        }
        TypedExprKind::IndirectCall { callee, args } => {
            collect_typed_expr_locals(callee, out);
            for arg in args {
                collect_typed_expr_locals(arg, out);
            }
        }
        TypedExprKind::DynamicCall { receiver, args, .. } => {
            collect_typed_expr_locals(receiver, out);
            for arg in args {
                collect_typed_expr_locals(arg, out);
            }
        }
        TypedExprKind::DynCoerce { expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::CancelTask { task: expr }
        | TypedExprKind::Resume { value: expr }
        | TypedExprKind::Try { expr, .. }
        | TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Field { base: expr, .. } => collect_typed_expr_locals(expr, out),
        TypedExprKind::Catch {
            body,
            param,
            handler,
            ..
        } => {
            out.insert(*param);
            collect_typed_block_locals(body, out);
            collect_typed_block_locals(handler, out);
        }
        TypedExprKind::HandleEffect { handler, body, .. } => {
            collect_typed_expr_locals(handler, out);
            collect_typed_block_locals(body, out);
        }
        TypedExprKind::Binary { lhs, rhs, .. } => {
            collect_typed_expr_locals(lhs, out);
            collect_typed_expr_locals(rhs, out);
        }
        TypedExprKind::Assign { target, value } => {
            collect_typed_expr_locals(target, out);
            collect_typed_expr_locals(value, out);
        }
        TypedExprKind::Index { base, index } => {
            collect_typed_expr_locals(base, out);
            collect_typed_expr_locals(index, out);
        }
        TypedExprKind::Array(items) => {
            for item in items {
                collect_typed_expr_locals(item, out);
            }
        }
        TypedExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                collect_typed_expr_locals(value, out);
            }
        }
        TypedExprKind::EnumInit { fields, .. } => {
            for value in fields {
                collect_typed_expr_locals(value, out);
            }
        }
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            collect_typed_expr_locals(cond, out);
            collect_typed_block_locals(then_block, out);
            if let Some(else_branch) = else_branch {
                collect_typed_expr_locals(else_branch, out);
            }
        }
        TypedExprKind::Match { scrutinee, arms } => {
            collect_typed_expr_locals(scrutinee, out);
            for arm in arms {
                collect_typed_pattern_locals(&arm.pattern, out);
                if let Some(guard) = &arm.guard {
                    collect_typed_expr_locals(guard, out);
                }
                collect_typed_expr_locals(&arm.body, out);
            }
        }
        TypedExprKind::SpawnTask { call, .. } => collect_typed_expr_locals(call, out),
        TypedExprKind::Block(block)
        | TypedExprKind::Scope { block }
        | TypedExprKind::Process { block } => collect_typed_block_locals(block, out),
        TypedExprKind::Return(value) => {
            if let Some(value) = value {
                collect_typed_expr_locals(value, out);
            }
        }
        TypedExprKind::Unit
        | TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Char(_)
        | TypedExprKind::Str(_)
        | TypedExprKind::Function(_)
        | TypedExprKind::GenericFunction { .. }
        | TypedExprKind::Break
        | TypedExprKind::Continue
        | TypedExprKind::Error => {}
    }
}

fn remap_typed_block(block: &mut TypedBlock, mapping: &BTreeMap<LocalId, LocalId>) {
    for stmt in &mut block.stmts {
        remap_typed_stmt(stmt, mapping);
    }
    if let Some(tail) = &mut block.tail {
        remap_typed_expr(tail, mapping);
    }
}

fn remap_local(id: &mut LocalId, mapping: &BTreeMap<LocalId, LocalId>) {
    if let Some(new_id) = mapping.get(id) {
        *id = *new_id;
    }
}

fn remap_typed_stmt(stmt: &mut TypedStmt, mapping: &BTreeMap<LocalId, LocalId>) {
    match stmt {
        TypedStmt::Let { local, init, .. } => {
            remap_local(local, mapping);
            if let Some(init) = init {
                remap_typed_expr(init, mapping);
            }
        }
        TypedStmt::Expr(expr) => remap_typed_expr(expr, mapping),
        TypedStmt::While { cond, body, .. } => {
            remap_typed_expr(cond, mapping);
            remap_typed_block(body, mapping);
        }
        TypedStmt::Loop { body, .. } => remap_typed_block(body, mapping),
        TypedStmt::For {
            local, iter, body, ..
        } => {
            remap_local(local, mapping);
            remap_typed_expr(iter, mapping);
            remap_typed_block(body, mapping);
        }
        TypedStmt::Return(value, _) => {
            if let Some(value) = value {
                remap_typed_expr(value, mapping);
            }
        }
        TypedStmt::Break(_) | TypedStmt::Continue(_) => {}
    }
}

fn remap_typed_pattern(pattern: &mut TypedPattern, mapping: &BTreeMap<LocalId, LocalId>) {
    match pattern {
        TypedPattern::Binding(id) => remap_local(id, mapping),
        TypedPattern::EnumVariant { fields, .. } => {
            for field in fields {
                remap_typed_pattern(field, mapping);
            }
        }
        TypedPattern::Struct { fields, .. } => {
            for (_, field) in fields {
                remap_typed_pattern(field, mapping);
            }
        }
        TypedPattern::Or(alternatives) => {
            for alternative in alternatives {
                remap_typed_pattern(alternative, mapping);
            }
        }
        TypedPattern::Wildcard | TypedPattern::Int(_) | TypedPattern::Bool(_) => {}
    }
}

fn remap_typed_expr(expr: &mut TypedExpr, mapping: &BTreeMap<LocalId, LocalId>) {
    match &mut expr.kind {
        TypedExprKind::Local(id) => remap_local(id, mapping),
        TypedExprKind::Call { args, .. }
        | TypedExprKind::Builtin { args, .. }
        | TypedExprKind::EffectCall { args, .. } => {
            for arg in args {
                remap_typed_expr(arg, mapping);
            }
        }
        TypedExprKind::IndirectCall { callee, args } => {
            remap_typed_expr(callee, mapping);
            for arg in args {
                remap_typed_expr(arg, mapping);
            }
        }
        TypedExprKind::DynamicCall { receiver, args, .. } => {
            remap_typed_expr(receiver, mapping);
            for arg in args {
                remap_typed_expr(arg, mapping);
            }
        }
        TypedExprKind::DynCoerce { expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::CancelTask { task: expr }
        | TypedExprKind::Resume { value: expr }
        | TypedExprKind::Try { expr, .. }
        | TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Field { base: expr, .. } => remap_typed_expr(expr, mapping),
        TypedExprKind::Catch {
            body,
            param,
            handler,
            ..
        } => {
            remap_local(param, mapping);
            remap_typed_block(body, mapping);
            remap_typed_block(handler, mapping);
        }
        TypedExprKind::HandleEffect { handler, body, .. } => {
            remap_typed_expr(handler, mapping);
            remap_typed_block(body, mapping);
        }
        TypedExprKind::Binary { lhs, rhs, .. } => {
            remap_typed_expr(lhs, mapping);
            remap_typed_expr(rhs, mapping);
        }
        TypedExprKind::Assign { target, value } => {
            remap_typed_expr(target, mapping);
            remap_typed_expr(value, mapping);
        }
        TypedExprKind::Index { base, index } => {
            remap_typed_expr(base, mapping);
            remap_typed_expr(index, mapping);
        }
        TypedExprKind::Array(items) => {
            for item in items {
                remap_typed_expr(item, mapping);
            }
        }
        TypedExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                remap_typed_expr(value, mapping);
            }
        }
        TypedExprKind::EnumInit { fields, .. } => {
            for value in fields {
                remap_typed_expr(value, mapping);
            }
        }
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            remap_typed_expr(cond, mapping);
            remap_typed_block(then_block, mapping);
            if let Some(else_branch) = else_branch {
                remap_typed_expr(else_branch, mapping);
            }
        }
        TypedExprKind::Match { scrutinee, arms } => {
            remap_typed_expr(scrutinee, mapping);
            for arm in arms {
                remap_typed_pattern(&mut arm.pattern, mapping);
                if let Some(guard) = &mut arm.guard {
                    remap_typed_expr(guard, mapping);
                }
                remap_typed_expr(&mut arm.body, mapping);
            }
        }
        TypedExprKind::SpawnTask { call, .. } => remap_typed_expr(call, mapping),
        TypedExprKind::Block(block)
        | TypedExprKind::Scope { block }
        | TypedExprKind::Process { block } => remap_typed_block(block, mapping),
        TypedExprKind::Return(value) => {
            if let Some(value) = value {
                remap_typed_expr(value, mapping);
            }
        }
        TypedExprKind::Unit
        | TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Char(_)
        | TypedExprKind::Str(_)
        | TypedExprKind::Function(_)
        | TypedExprKind::GenericFunction { .. }
        | TypedExprKind::Break
        | TypedExprKind::Continue
        | TypedExprKind::Error => {}
    }
}

fn effect_summary(
    function: &TypedFunction,
    effects: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let handled = BTreeSet::new();
    collect_block_effects(&function.body, effects, &handled, &mut out);
    for requirement in &function.requires {
        collect_expr_effects(requirement, effects, &handled, &mut out);
    }
    for guarantee in &function.ensures {
        collect_expr_effects(guarantee, effects, &handled, &mut out);
    }
    out
}

fn collect_block_effects(
    block: &TypedBlock,
    effects: &BTreeMap<String, BTreeSet<String>>,
    handled: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    for stmt in &block.stmts {
        collect_stmt_effects(stmt, effects, handled, out);
    }
    if let Some(tail) = &block.tail {
        collect_expr_effects(tail, effects, handled, out);
    }
}

fn collect_stmt_effects(
    stmt: &TypedStmt,
    effects: &BTreeMap<String, BTreeSet<String>>,
    handled: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    match stmt {
        TypedStmt::Let { init, .. } => {
            if let Some(init) = init {
                collect_expr_effects(init, effects, handled, out);
            }
        }
        TypedStmt::Expr(expr) => collect_expr_effects(expr, effects, handled, out),
        TypedStmt::While { cond, body, .. } => {
            collect_expr_effects(cond, effects, handled, out);
            collect_block_effects(body, effects, handled, out);
        }
        TypedStmt::Loop { body, .. } => {
            collect_block_effects(body, effects, handled, out);
        }
        TypedStmt::For { iter, body, .. } => {
            collect_expr_effects(iter, effects, handled, out);
            collect_block_effects(body, effects, handled, out);
        }
        TypedStmt::Return(value, _) => {
            if let Some(value) = value {
                collect_expr_effects(value, effects, handled, out);
            }
        }
        TypedStmt::Break(_) | TypedStmt::Continue(_) => {}
    }
}

fn collect_expr_effects(
    expr: &TypedExpr,
    effects: &BTreeMap<String, BTreeSet<String>>,
    handled: &BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    match &expr.kind {
        TypedExprKind::Call {
            module,
            function,
            args,
            ..
        } => {
            for arg in args {
                collect_expr_effects(arg, effects, handled, out);
            }
            let callee = effects.get(function).or_else(|| {
                if module.is_empty() {
                    None
                } else {
                    effects.get(&format!("{module}::{function}"))
                }
            });
            if let Some(callee) = callee {
                for effect in callee {
                    if !handled.contains(effect) {
                        out.insert(effect.clone());
                    }
                }
            }
        }
        TypedExprKind::EffectCall { effect, args, .. } => {
            for arg in args {
                collect_expr_effects(arg, effects, handled, out);
            }
            if !handled.contains(effect) {
                out.insert(effect.clone());
            }
        }
        TypedExprKind::HandleEffect {
            effect,
            handler,
            body,
        } => {
            collect_expr_effects(handler, effects, handled, out);
            let mut inner = handled.clone();
            inner.insert(effect.clone());
            collect_block_effects(body, effects, &inner, out);
        }
        TypedExprKind::Process { block } => {
            collect_block_effects(block, effects, handled, out);
            if !handled.contains("Process") {
                out.insert("Process".to_string());
            }
        }
        TypedExprKind::SpawnTask { call, .. } => {
            // Handlers are thread-local and are not inherited by spawned
            // tasks, so the current handler set must not mask task effects.
            collect_expr_effects(call, effects, &BTreeSet::new(), out);
        }
        TypedExprKind::IndirectCall { callee, args } => {
            collect_expr_effects(callee, effects, handled, out);
            for arg in args {
                collect_expr_effects(arg, effects, handled, out);
            }
        }
        TypedExprKind::DynamicCall { receiver, args, .. } => {
            collect_expr_effects(receiver, effects, handled, out);
            for arg in args {
                collect_expr_effects(arg, effects, handled, out);
            }
        }
        TypedExprKind::Builtin { args, .. } => {
            for arg in args {
                collect_expr_effects(arg, effects, handled, out);
            }
        }
        TypedExprKind::DynCoerce { expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::CancelTask { task: expr }
        | TypedExprKind::Resume { value: expr }
        | TypedExprKind::Try { expr, .. }
        | TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Field { base: expr, .. } => {
            collect_expr_effects(expr, effects, handled, out);
        }
        TypedExprKind::Catch { body, handler, .. } => {
            collect_block_effects(body, effects, handled, out);
            collect_block_effects(handler, effects, handled, out);
        }
        TypedExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_effects(lhs, effects, handled, out);
            collect_expr_effects(rhs, effects, handled, out);
        }
        TypedExprKind::Assign { target, value } => {
            collect_expr_effects(target, effects, handled, out);
            collect_expr_effects(value, effects, handled, out);
        }
        TypedExprKind::Index { base, index } => {
            collect_expr_effects(base, effects, handled, out);
            collect_expr_effects(index, effects, handled, out);
        }
        TypedExprKind::Array(items) => {
            for item in items {
                collect_expr_effects(item, effects, handled, out);
            }
        }
        TypedExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                collect_expr_effects(value, effects, handled, out);
            }
        }
        TypedExprKind::EnumInit { fields, .. } => {
            for value in fields {
                collect_expr_effects(value, effects, handled, out);
            }
        }
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            collect_expr_effects(cond, effects, handled, out);
            collect_block_effects(then_block, effects, handled, out);
            if let Some(else_branch) = else_branch {
                collect_expr_effects(else_branch, effects, handled, out);
            }
        }
        TypedExprKind::Match { scrutinee, arms } => {
            collect_expr_effects(scrutinee, effects, handled, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_expr_effects(guard, effects, handled, out);
                }
                collect_expr_effects(&arm.body, effects, handled, out);
            }
        }
        TypedExprKind::Block(block) | TypedExprKind::Scope { block } => {
            collect_block_effects(block, effects, handled, out);
        }
        TypedExprKind::Return(value) => {
            if let Some(value) = value {
                collect_expr_effects(value, effects, handled, out);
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

fn typed_block_has_return(block: &TypedBlock) -> bool {
    block.stmts.iter().any(typed_stmt_has_return)
        || block
            .tail
            .as_ref()
            .is_some_and(|expr| typed_expr_has_return(expr))
}

fn typed_stmt_has_return(stmt: &TypedStmt) -> bool {
    match stmt {
        TypedStmt::Let { init, .. } => init.as_ref().is_some_and(typed_expr_has_return),
        TypedStmt::Expr(expr) => typed_expr_has_return(expr),
        TypedStmt::While { cond, body, .. } => {
            typed_expr_has_return(cond) || typed_block_has_return(body)
        }
        TypedStmt::Loop { body, .. } => typed_block_has_return(body),
        TypedStmt::For { iter, body, .. } => {
            typed_expr_has_return(iter) || typed_block_has_return(body)
        }
        TypedStmt::Return(_, _) => true,
        TypedStmt::Break(_) | TypedStmt::Continue(_) => false,
    }
}

fn typed_expr_has_return(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Return(_) => true,
        TypedExprKind::Call { args, .. }
        | TypedExprKind::Builtin { args, .. }
        | TypedExprKind::EffectCall { args, .. } => args.iter().any(typed_expr_has_return),
        TypedExprKind::IndirectCall { callee, args } => {
            typed_expr_has_return(callee) || args.iter().any(typed_expr_has_return)
        }
        TypedExprKind::DynamicCall { receiver, args, .. } => {
            typed_expr_has_return(receiver) || args.iter().any(typed_expr_has_return)
        }
        TypedExprKind::Binary { lhs, rhs, .. } => {
            typed_expr_has_return(lhs) || typed_expr_has_return(rhs)
        }
        TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::Try { expr, .. }
        | TypedExprKind::DynCoerce { expr, .. }
        | TypedExprKind::SpawnTask { call: expr, .. }
        | TypedExprKind::CancelTask { task: expr }
        | TypedExprKind::Resume { value: expr } => typed_expr_has_return(expr),
        TypedExprKind::Assign { target, value } => {
            typed_expr_has_return(target) || typed_expr_has_return(value)
        }
        TypedExprKind::Field { base, .. } => typed_expr_has_return(base),
        TypedExprKind::Index { base, index } => {
            typed_expr_has_return(base) || typed_expr_has_return(index)
        }
        TypedExprKind::Array(items) => items.iter().any(typed_expr_has_return),
        TypedExprKind::StructInit { fields, .. } => {
            fields.iter().any(|(_, value)| typed_expr_has_return(value))
        }
        TypedExprKind::EnumInit { fields, .. } => fields.iter().any(typed_expr_has_return),
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            typed_expr_has_return(cond)
                || typed_block_has_return(then_block)
                || else_branch
                    .as_ref()
                    .is_some_and(|expr| typed_expr_has_return(expr))
        }
        TypedExprKind::Match { scrutinee, arms } => {
            typed_expr_has_return(scrutinee)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(typed_expr_has_return)
                        || typed_expr_has_return(&arm.body)
                })
        }
        TypedExprKind::Catch { body, handler, .. } => {
            typed_block_has_return(body) || typed_block_has_return(handler)
        }
        TypedExprKind::Block(block)
        | TypedExprKind::Scope { block }
        | TypedExprKind::Process { block }
        | TypedExprKind::HandleEffect { body: block, .. } => typed_block_has_return(block),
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
        | TypedExprKind::Error => false,
    }
}

fn multi_shot_value_ty(ty: &Ty) -> bool {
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

fn struct_layout(attrs: &[Attribute]) -> StructLayout {
    for attr in attrs {
        if attr.name != "repr" {
            continue;
        }
        if attr.args.iter().any(|arg| arg == "packed") {
            return StructLayout::Packed;
        }
        if attr.args.iter().any(|arg| arg == "C") {
            return StructLayout::C;
        }
    }
    StructLayout::Default
}

fn generic_names(params: &[GenericParam]) -> Vec<String> {
    params
        .iter()
        .map(|param| param.name.name.clone())
        .filter(|name| !name.starts_with('\''))
        .collect()
}

fn lifetime_bounds(params: &[GenericParam]) -> BTreeMap<String, Vec<String>> {
    params
        .iter()
        .filter(|param| param.name.name.starts_with('\''))
        .filter(|param| !param.lifetime_bounds.is_empty())
        .map(|param| (param.name.name.clone(), param.lifetime_bounds.clone()))
        .collect()
}

fn lifetime_names(params: &[GenericParam]) -> Vec<String> {
    params
        .iter()
        .map(|param| param.name.name.clone())
        .filter(|name| name.starts_with('\''))
        .collect()
}

fn where_clause_bounds(predicates: &[WherePredicate]) -> BTreeMap<String, Vec<String>> {
    let mut bounds = BTreeMap::new();
    for predicate in predicates {
        let Type::Path(path) = &predicate.ty else {
            continue;
        };
        if path.segments.len() != 1 || !path.args.is_empty() || !path.lifetime_args.is_empty() {
            continue;
        }
        let name = path.segments[0].name.clone();
        for bound in &predicate.bounds {
            bounds
                .entry(name.clone())
                .or_insert_with(Vec::new)
                .push(bound.as_string());
        }
    }
    bounds
}

fn generic_bounds(params: &[GenericParam]) -> BTreeMap<String, Vec<String>> {
    params
        .iter()
        .filter(|param| !param.bounds.is_empty())
        .map(|param| {
            (
                param.name.name.clone(),
                param.bounds.iter().map(|bound| bound.as_string()).collect(),
            )
        })
        .collect()
}

fn type_key(ty: &Ty) -> String {
    ty.display()
}

/// Path-sensitive "does this block always leave the function?" analysis.
///
/// The old checker only asked whether *any* `return` appeared, which accepted
/// functions whose conditional return left other paths falling off the end.
fn block_definitely_returns(block: &TypedBlock) -> bool {
    if block.stmts.iter().any(stmt_definitely_returns) {
        return true;
    }
    block
        .tail
        .as_ref()
        .is_some_and(|tail| expr_definitely_returns(tail))
}

fn stmt_definitely_returns(stmt: &TypedStmt) -> bool {
    match stmt {
        TypedStmt::Return(..) => true,
        TypedStmt::Expr(expr) => expr_definitely_returns(expr),
        // `loop { ... }` without a break never falls through to the next
        // statement.  Network futures such as `stream_next` rely on this.
        TypedStmt::Loop { body, .. } => !block_contains_break(body),
        _ => false,
    }
}

fn block_contains_break(block: &TypedBlock) -> bool {
    block.stmts.iter().any(stmt_contains_break)
        || block
            .tail
            .as_ref()
            .is_some_and(|tail| expr_contains_break(tail))
}

fn stmt_contains_break(stmt: &TypedStmt) -> bool {
    match stmt {
        TypedStmt::Break(_) => true,
        TypedStmt::Expr(expr) => expr_contains_break(expr),
        TypedStmt::While { body, .. } => block_contains_break(body),
        TypedStmt::Loop { body, .. } => block_contains_break(body),
        TypedStmt::For { body, .. } => block_contains_break(body),
        TypedStmt::Return(Some(expr), _) => expr_contains_break(expr),
        _ => false,
    }
}

fn expr_contains_break(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Break => true,
        TypedExprKind::Block(block) => block_contains_break(block),
        TypedExprKind::If {
            then_block,
            else_branch,
            ..
        } => {
            block_contains_break(then_block)
                || else_branch
                    .as_ref()
                    .is_some_and(|branch| expr_contains_break(branch))
        }
        TypedExprKind::Match { arms, .. } => arms.iter().any(|arm| expr_contains_break(&arm.body)),
        TypedExprKind::Binary { lhs, rhs, .. } => {
            expr_contains_break(lhs) || expr_contains_break(rhs)
        }
        TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::Field { base: expr, .. } => expr_contains_break(expr),
        TypedExprKind::Return(Some(expr)) => expr_contains_break(expr),
        _ => false,
    }
}

fn expr_definitely_returns(expr: &TypedExpr) -> bool {
    match &expr.kind {
        TypedExprKind::Return(_) => true,
        TypedExprKind::Builtin { name, .. } if name == "exit" => true,
        TypedExprKind::Block(block) => block_definitely_returns(block),
        TypedExprKind::If {
            then_block,
            else_branch,
            ..
        } => {
            block_definitely_returns(then_block)
                && else_branch
                    .as_ref()
                    .is_some_and(|branch| expr_definitely_returns(branch))
        }
        TypedExprKind::Match { arms, .. } => {
            !arms.is_empty() && arms.iter().all(|arm| expr_definitely_returns(&arm.body))
        }
        _ => matches!(expr.ty, Ty::Never),
    }
}

fn type_contains_projection(ty: &Ty) -> bool {
    match ty {
        Ty::Param(name) => name == "Self" || name.contains("::"),
        Ty::Array(inner, _) | Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Task(inner) => {
            type_contains_projection(inner)
        }
        Ty::Generic(_, args) => args.iter().any(type_contains_projection),
        Ty::Fn { params, ret } => {
            params.iter().any(type_contains_projection) || type_contains_projection(ret)
        }
        Ty::Dyn { bindings, .. } => bindings
            .values()
            .any(|binding| type_contains_projection(&binding.ty)),
        _ => false,
    }
}

fn strip_receiver(mut ty: &Ty) -> &Ty {
    loop {
        match ty {
            Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => ty = inner,
            _ => return ty,
        }
    }
}

pub(crate) fn ty_has_type_param(ty: &Ty) -> bool {
    match ty {
        Ty::Param(_) => true,
        Ty::Array(inner, _) | Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Task(inner) => {
            ty_has_type_param(inner)
        }
        Ty::Generic(_, args) => args.iter().any(ty_has_type_param),
        Ty::Fn { params, ret } => params.iter().any(ty_has_type_param) || ty_has_type_param(ret),
        Ty::Dyn { bindings, .. } => bindings
            .values()
            .any(|binding| ty_has_type_param(&binding.ty)),
        _ => false,
    }
}

fn struct_name_of(ty: &Ty) -> Option<String> {
    match ty {
        Ty::Struct(name) | Ty::Enum(name) | Ty::Generic(name, _) => Some(name.clone()),
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => struct_name_of(inner),
        _ => None,
    }
}

fn type_supports_equality(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Unit
            | Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::I128
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::U128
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
            | Ty::Never
            | Ty::Error
    )
}

fn compatible(expected: &Ty, found: &Ty) -> bool {
    expected == found || expected.is_error() || found.is_error() || matches!(found, Ty::Never)
}

fn unify_branch_types(a: &Ty, b: &Ty) -> Option<Ty> {
    if a == b {
        Some(a.clone())
    } else if matches!(a, Ty::Never) {
        Some(b.clone())
    } else if matches!(b, Ty::Never) {
        Some(a.clone())
    } else if a.is_error() {
        Some(b.clone())
    } else if b.is_error() {
        Some(a.clone())
    } else {
        None
    }
}

pub(crate) fn substitute(ty: &Ty, substitution: &BTreeMap<String, Ty>) -> Ty {
    match ty {
        Ty::Param(name) => {
            if let Some(value) = substitution.get(name) {
                return value.clone();
            }
            if let Some((prefix, suffix)) = name.split_once("::") {
                if let Some(value) = substitution.get(prefix) {
                    return Ty::Param(format!("{}::{suffix}", value.display()));
                }
            }
            ty.clone()
        }
        Ty::Ref { mutable, inner } => Ty::Ref {
            mutable: *mutable,
            inner: Box::new(substitute(inner, substitution)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute(inner, substitution)),
        },
        Ty::Task(inner) => Ty::Task(Box::new(substitute(inner, substitution))),
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|ty| substitute(ty, substitution))
                .collect(),
            ret: Box::new(substitute(ret, substitution)),
        },
        Ty::Generic(name, args) => Ty::Generic(
            name.clone(),
            args.iter().map(|ty| substitute(ty, substitution)).collect(),
        ),
        other => other.clone(),
    }
}

fn unify_pattern(param: &Ty, arg: &Ty, substitution: &mut BTreeMap<String, Ty>) {
    match (param, arg) {
        (Ty::Param(name), ty) => {
            substitution
                .entry(name.clone())
                .or_insert_with(|| ty.clone());
        }
        (
            Ty::Ref {
                mutable: a,
                inner: a_inner,
                ..
            },
            Ty::Ref {
                mutable: b,
                inner: b_inner,
                ..
            },
        ) if a == b => unify_pattern(a_inner, b_inner, substitution),
        (
            Ty::Ptr {
                mutable: a,
                inner: a_inner,
            },
            Ty::Ptr {
                mutable: b,
                inner: b_inner,
            },
        ) if a == b => unify_pattern(a_inner, b_inner, substitution),
        (Ty::Task(a_inner), Ty::Task(b_inner)) => unify_pattern(a_inner, b_inner, substitution),
        (
            Ty::Fn {
                params: a_params,
                ret: a_ret,
            },
            Ty::Fn {
                params: b_params,
                ret: b_ret,
            },
        ) if a_params.len() == b_params.len() => {
            for (a, b) in a_params.iter().zip(b_params) {
                unify_pattern(a, b, substitution);
            }
            unify_pattern(a_ret, b_ret, substitution);
        }
        (Ty::Generic(a_name, a_args), Ty::Generic(b_name, b_args))
            if a_name == b_name && a_args.len() == b_args.len() =>
        {
            for (a, b) in a_args.iter().zip(b_args) {
                unify_pattern(a, b, substitution);
            }
        }
        _ => {}
    }
}

fn ffi_type_ok(ty: &Ty) -> bool {
    match ty {
        Ty::I8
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
        | Ty::String
        | Ty::Str
        | Ty::Ptr { .. }
        | Ty::Ref { .. } => true,
        Ty::Fn { params, ret } => params.iter().all(ffi_type_ok) && ffi_return_ok(ret),
        _ => false,
    }
}

fn ffi_contains_callback(ty: &Ty) -> bool {
    match ty {
        Ty::Fn { .. } => true,
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } => ffi_contains_callback(inner),
        _ => false,
    }
}

fn ffi_return_ok(ty: &Ty) -> bool {
    *ty == Ty::Unit || ffi_type_ok(ty)
}

fn builtin_signature(name: &str) -> Option<FnSig> {
    let (params, ret) = match name {
        "print_i32" | "println_i32" => (vec![Ty::I32], Ty::Unit),
        "print_i64" | "println_i64" => (vec![Ty::I64], Ty::Unit),
        "print_bool" | "println_bool" => (vec![Ty::Bool], Ty::Unit),
        "print_f64" | "println_f64" => (vec![Ty::F64], Ty::Unit),
        "print_str" | "println_str" => (vec![Ty::String], Ty::Unit),
        "assert" => (vec![Ty::Bool], Ty::Unit),
        "yield_now" => (Vec::new(), Ty::Unit),
        "task_park" => (Vec::new(), Ty::Unit),
        "waker_current_handle" => (Vec::new(), Ty::U64),
        "waker_retain_handle" => (vec![Ty::U64], Ty::U64),
        "waker_wake_handle" => (vec![Ty::U64], Ty::Unit),
        "waker_release_handle" => (vec![Ty::U64], Ty::Unit),
        "waker_park_count" => (Vec::new(), Ty::I64),
        "waker_wake_count" => (Vec::new(), Ty::I64),
        "timer_park" => (vec![Ty::U64], Ty::Unit),
        "wait_io" => (vec![Ty::I32, Ty::U64, Ty::I64], Ty::Unit),
        "timer_cancel_task" => (vec![Ty::U64, Ty::U64], Ty::Unit),
        "timer_sleep_ms" => (vec![Ty::I32], Ty::Unit),
        "alloc" => (vec![Ty::I64], Ty::U64),
        "dealloc" => (vec![Ty::U64], Ty::Unit),
        "realloc" => (vec![Ty::U64, Ty::I64], Ty::U64),
        "ptr_store_i32" => (vec![Ty::U64, Ty::I32], Ty::Unit),
        "ptr_load_i32" => (vec![Ty::U64], Ty::I32),
        "ptr_store_i32_at" => (vec![Ty::U64, Ty::I32, Ty::I32], Ty::Unit),
        "ptr_load_i32_at" => (vec![Ty::U64, Ty::I32], Ty::I32),
        "allocator_live_bytes" | "allocator_live_count" => (Vec::new(), Ty::I64),
        "arena_new" => (Vec::new(), Ty::U64),
        "arena_alloc" => (vec![Ty::U64, Ty::I64], Ty::U64),
        "arena_reset" | "arena_free" => (vec![Ty::U64], Ty::Unit),
        "arena_used_bytes" => (vec![Ty::U64], Ty::I64),
        "executor_workers" | "executor_pending" | "executor_dropped" | "executor_shutdown" => {
            (Vec::new(), Ty::I32)
        }
        "executor_configure_workers" => (vec![Ty::I32], Ty::I32),
        "blocking_pool_workers" => (Vec::new(), Ty::I32),
        "blocking_pool_configure" => (vec![Ty::I32], Ty::I32),
        "mpsc_i32_new" => (Vec::new(), Ty::U64),
        "mpsc_i32_send" => (vec![Ty::U64, Ty::I32], Ty::I32),
        "mpsc_i32_try_recv" => (vec![Ty::U64], Ty::I64),
        "mpsc_i32_close" | "mpsc_i32_free" => (vec![Ty::U64], Ty::Unit),
        "mutex_i32_new" => (vec![Ty::I32], Ty::U64),
        "mutex_i32_try_lock" | "mutex_i32_lock" => (vec![Ty::U64], Ty::I32),
        "mutex_i32_unlock" | "mutex_i32_free" => (vec![Ty::U64], Ty::Unit),
        "mutex_i32_get" => (vec![Ty::U64], Ty::I32),
        "mutex_i32_set" => (vec![Ty::U64, Ty::I32], Ty::Unit),
        "rwlock_i32_new" => (vec![Ty::I32], Ty::U64),
        "rwlock_i32_try_read_lock" | "rwlock_i32_try_write_lock" => (vec![Ty::U64], Ty::I32),
        "rwlock_i32_unlock" | "rwlock_i32_free" => (vec![Ty::U64], Ty::Unit),
        "rwlock_i32_get" => (vec![Ty::U64], Ty::I32),
        "rwlock_i32_set" => (vec![Ty::U64, Ty::I32], Ty::Unit),
        "semaphore_new" => (vec![Ty::I64], Ty::U64),
        "semaphore_try_acquire" => (vec![Ty::U64], Ty::I32),
        "semaphore_release" | "semaphore_free" => (vec![Ty::U64], Ty::Unit),
        "semaphore_available" => (vec![Ty::U64], Ty::I64),
        "semaphore_i32_new" => (vec![Ty::I32], Ty::U64),
        "semaphore_i32_try_acquire" => (vec![Ty::U64], Ty::I32),
        "semaphore_i32_release" | "semaphore_i32_free" => (vec![Ty::U64], Ty::Unit),
        "semaphore_i32_count" => (vec![Ty::U64], Ty::I32),
        "bcast_i32_new" => (Vec::new(), Ty::U64),
        "bcast_i32_subscribe" => (vec![Ty::U64], Ty::U64),
        "bcast_i32_send" => (vec![Ty::U64, Ty::I32], Ty::I32),
        "bcast_i32_try_recv" => (vec![Ty::U64], Ty::I64),
        "bcast_i32_close" | "bcast_i32_free_hub" | "bcast_i32_free_rx" => (vec![Ty::U64], Ty::Unit),
        "watch_i32_new" => (vec![Ty::I32], Ty::U64),
        "watch_i32_subscribe" => (vec![Ty::U64], Ty::U64),
        "watch_i32_send" => (vec![Ty::U64, Ty::I32], Ty::Unit),
        "watch_i32_try_recv" => (vec![Ty::U64], Ty::I64),
        "watch_i32_close" | "watch_i32_free_hub" | "watch_i32_free_rx" => (vec![Ty::U64], Ty::Unit),
        "oneshot_i32_new" => (Vec::new(), Ty::U64),
        "oneshot_i32_send" => (vec![Ty::U64, Ty::I32], Ty::I32),
        "oneshot_i32_try_recv" => (vec![Ty::U64], Ty::I64),
        "oneshot_i32_close" | "oneshot_i32_free" => (vec![Ty::U64], Ty::Unit),
        "mpsc_new" => (Vec::new(), Ty::U64),
        "mpsc_close" | "mpsc_free" => (vec![Ty::U64], Ty::Unit),
        "bcast_generic_new" => (Vec::new(), Ty::U64),
        "bcast_generic_subscribe" => (vec![Ty::U64], Ty::U64),
        "bcast_generic_close" | "bcast_generic_free_hub" | "bcast_generic_free_rx" => {
            (vec![Ty::U64], Ty::Unit)
        }
        "watch_generic_subscribe" => (vec![Ty::U64], Ty::U64),
        "watch_generic_close" | "watch_generic_free_hub" | "watch_generic_free_rx" => {
            (vec![Ty::U64], Ty::Unit)
        }
        "mutex_generic_try_lock" | "mutex_generic_lock_blocking" => (vec![Ty::U64], Ty::I32),
        "mutex_generic_unlock" | "mutex_generic_free" => (vec![Ty::U64], Ty::Unit),
        "rwlock_generic_try_read_lock" | "rwlock_generic_try_write_lock" => {
            (vec![Ty::U64], Ty::I32)
        }
        "rwlock_generic_unlock" | "rwlock_generic_free" => (vec![Ty::U64], Ty::Unit),
        "process_spawn" => (vec![Ty::String, Ty::String], Ty::U64),
        "process_spawn_pty" => (vec![Ty::String, Ty::String], Ty::U64),
        "process_spawn_pty_argv" => (
            vec![Ty::String, Ty::String, Ty::String, Ty::String],
            Ty::U64,
        ),
        "process_spawn_argv" => (
            vec![Ty::String, Ty::String, Ty::String, Ty::String],
            Ty::U64,
        ),
        "process_spawn_vectors" => (vec![Ty::String, Ty::U64, Ty::String, Ty::U64], Ty::U64),
        "process_vector_new" => (Vec::new(), Ty::U64),
        "process_vector_push" => (vec![Ty::U64, Ty::String], Ty::I32),
        "process_vector_free" => (vec![Ty::U64], Ty::Unit),
        "process_pid" => (vec![Ty::U64], Ty::I32),
        "process_try_read_line" => (vec![Ty::U64], Ty::I32),
        "process_line" => (vec![Ty::U64], Ty::String),
        "process_try_read_stderr_line" => (vec![Ty::U64], Ty::I32),
        "process_stderr_line" => (vec![Ty::U64], Ty::String),
        "process_write" => (vec![Ty::U64, Ty::String], Ty::I32),
        "process_flush" => (vec![Ty::U64], Ty::I32),
        "process_close_stdin" => (vec![Ty::U64], Ty::Unit),
        "process_free" => (vec![Ty::U64], Ty::Unit),
        "process_cancel" => (vec![Ty::U64, Ty::I32], Ty::I32),
        "process_kill" => (vec![Ty::U64], Ty::I32),
        "process_exit_code" => (vec![Ty::U64], Ty::I32),
        "process_termination_signal" => (vec![Ty::U64], Ty::I32),
        "process_is_running" => (vec![Ty::U64], Ty::Bool),
        "process_signal" => (vec![Ty::U64, Ty::I32], Ty::I32),
        "process_signal_group" => (vec![Ty::U64, Ty::I32], Ty::I32),
        "process_is_pty" => (vec![Ty::U64], Ty::Bool),
        "process_set_pty_size" => (vec![Ty::U64, Ty::I32, Ty::I32], Ty::I32),
        "process_pty_rows" => (vec![Ty::U64], Ty::I32),
        "process_pty_cols" => (vec![Ty::U64], Ty::I32),
        "unix_listener_new" => (vec![Ty::String], Ty::U64),
        "unix_listener_try_accept" => (vec![Ty::U64], Ty::U64),
        "unix_listener_free" => (vec![Ty::U64], Ty::Unit),
        "unix_connect_start" => (vec![Ty::String], Ty::U64),
        "unix_connect_status" => (vec![Ty::U64], Ty::I32),
        "unix_stream_try_read_line" => (vec![Ty::U64], Ty::I32),
        "unix_stream_wait_readable" | "unix_stream_wait_writable" => {
            (vec![Ty::U64, Ty::I32], Ty::I32)
        }
        "unix_stream_line" => (vec![Ty::U64], Ty::String),
        "unix_stream_write_line" => (vec![Ty::U64, Ty::String], Ty::I32),
        "unix_stream_flush" => (vec![Ty::U64], Ty::I32),
        "unix_stream_free" => (vec![Ty::U64], Ty::Unit),
        "tcp_listener_new" => (vec![Ty::String, Ty::I32], Ty::U64),
        "tcp_listener_port" => (vec![Ty::U64], Ty::I32),
        "tcp_listener_try_accept" => (vec![Ty::U64], Ty::U64),
        "tcp_listener_free" => (vec![Ty::U64], Ty::Unit),
        "tcp_connect_start" => (vec![Ty::String, Ty::I32], Ty::U64),
        "tcp_connect_status" => (vec![Ty::U64], Ty::I32),
        "tcp_stream_try_read_line" => (vec![Ty::U64], Ty::I32),
        "tcp_stream_wait_readable" | "tcp_stream_wait_writable" => {
            (vec![Ty::U64, Ty::I32], Ty::I32)
        }
        "tcp_stream_line" => (vec![Ty::U64], Ty::String),
        "tcp_stream_write_line" => (vec![Ty::U64, Ty::String], Ty::I32),
        "tcp_stream_flush" => (vec![Ty::U64], Ty::I32),
        "tcp_stream_free" => (vec![Ty::U64], Ty::Unit),
        "udp_socket_new" => (vec![Ty::String, Ty::I32], Ty::U64),
        "udp_socket_port" => (vec![Ty::U64], Ty::I32),
        "udp_socket_try_recv" => (vec![Ty::U64], Ty::I32),
        "udp_socket_line" => (vec![Ty::U64], Ty::String),
        "udp_socket_peer_host" => (vec![Ty::U64], Ty::String),
        "udp_socket_peer_port" => (vec![Ty::U64], Ty::I32),
        "udp_socket_send_to" => (vec![Ty::U64, Ty::String, Ty::I32, Ty::String], Ty::I32),
        "udp_socket_flush" => (vec![Ty::U64], Ty::I32),
        "udp_socket_free" => (vec![Ty::U64], Ty::Unit),
        "joinset_generic_new" => (Vec::new(), Ty::U64),
        "joinset_generic_push" => (vec![Ty::U64, Ty::U64], Ty::Unit),
        "joinset_generic_len" => (vec![Ty::U64], Ty::I32),
        "joinset_generic_take_done" => (vec![Ty::U64], Ty::U64),
        "joinset_generic_select_done" => (vec![Ty::U64], Ty::U64),
        "joinset_generic_free" => (vec![Ty::U64], Ty::Unit),
        "task_handle_destroy" => (vec![Ty::U64], Ty::Unit),
        "joinset_i32_new" => (Vec::new(), Ty::U64),
        "joinset_i32_push" => (vec![Ty::U64, Ty::U64], Ty::Unit),
        "joinset_i32_len" => (vec![Ty::U64], Ty::I32),
        "joinset_i32_free" => (vec![Ty::U64], Ty::Unit),
        "file_open" => (vec![Ty::String, Ty::String], Ty::U64),
        "file_try_read_line" => (vec![Ty::U64], Ty::I32),
        "file_line" => (vec![Ty::U64], Ty::String),
        "string_free" => (vec![Ty::String], Ty::Unit),
        "string_free_ref" => (
            vec![Ty::Ref {
                mutable: false,
                inner: Box::new(Ty::String),
            }],
            Ty::Unit,
        ),
        "file_write_line" => (vec![Ty::U64, Ty::String], Ty::I32),
        "file_flush" => (vec![Ty::U64], Ty::I32),
        "file_free" => (vec![Ty::U64], Ty::Unit),
        "fs_remove" => (vec![Ty::String], Ty::Bool),
        "fs_exists" => (vec![Ty::String], Ty::Bool),
        "str_len" => (vec![Ty::String], Ty::I32),
        "vec_data" => (vec![Ty::U64], Ty::U64),
        "str_eq" => (vec![Ty::String, Ty::String], Ty::Bool),
        "str_eq_ref" => (
            vec![
                Ty::Ref {
                    mutable: false,
                    inner: Box::new(Ty::String),
                },
                Ty::String,
            ],
            Ty::Bool,
        ),
        "assert_eq_i32" => (vec![Ty::I32, Ty::I32], Ty::Unit),
        "panic" => (vec![Ty::String], Ty::Never),
        "exit" => (vec![Ty::I32], Ty::Never),
        _ => return None,
    };
    Some(FnSig {
        module: String::new(),
        name: name.to_string(),
        params,
        ret,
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
    })
}

fn type_lifetime(ty: Option<&Type>) -> Option<String> {
    match ty? {
        Type::Ref { lifetime, .. } => lifetime.clone(),
        _ => None,
    }
}

fn integer_literal_bounds(ty: &Ty) -> Option<(bool, u128)> {
    Some(match ty {
        Ty::I8 => (true, i8::MAX as u128),
        Ty::I16 => (true, i16::MAX as u128),
        Ty::I32 => (true, i32::MAX as u128),
        Ty::I64 | Ty::Isize => (true, i64::MAX as u128),
        Ty::I128 => (true, i128::MAX as u128),
        Ty::U8 => (false, u8::MAX as u128),
        Ty::U16 => (false, u16::MAX as u128),
        Ty::U32 => (false, u32::MAX as u128),
        Ty::U64 | Ty::Usize => (false, u64::MAX as u128),
        Ty::U128 => (false, u128::MAX),
        _ => return None,
    })
}

fn positive_int_literal_fits(value: u128, ty: &Ty) -> bool {
    match integer_literal_bounds(ty) {
        Some((_, max)) => value <= max,
        None => true,
    }
}

fn negative_int_literal_fits(magnitude: u128, ty: &Ty) -> bool {
    match integer_literal_bounds(ty) {
        Some((true, max)) => magnitude <= max + 1,
        _ => false,
    }
}

fn int_bits_fit(bits: i128, ty: &Ty, source_unsigned: bool) -> bool {
    match ty {
        Ty::I128 => !(source_unsigned && bits < 0),
        Ty::U128 => source_unsigned || bits >= 0,
        _ => match integer_literal_bounds(ty) {
            Some((true, max)) => {
                let min = -(max as i128) - 1;
                bits >= min && bits <= max as i128
            }
            Some((false, max)) => bits >= 0 && (bits as u128) <= max,
            None => true,
        },
    }
}

fn typed_pattern_is_catch_all(pattern: &TypedPattern) -> bool {
    match pattern {
        TypedPattern::Wildcard | TypedPattern::Binding(_) => true,
        TypedPattern::Or(alternatives) => alternatives.iter().any(typed_pattern_is_catch_all),
        _ => false,
    }
}

/// Whether a pattern covers every possible payload value for one enum variant.
///
/// We intentionally stay conservative: a payload pattern is irrefutable only
/// when it is a wildcard, a binding, or an `|` alternative containing one.
/// Literal patterns such as `E::Only(0)` therefore do not count as covering
/// `E::Only`, which keeps exhaustive checking sound without full range analysis.
fn pattern_is_irrefutable(pattern: &TypedPattern) -> bool {
    match pattern {
        TypedPattern::Wildcard | TypedPattern::Binding(_) => true,
        TypedPattern::Or(alternatives) => alternatives.iter().any(pattern_is_irrefutable),
        TypedPattern::Struct { fields, .. } => fields
            .iter()
            .all(|(_, field)| pattern_is_irrefutable(field)),
        _ => false,
    }
}

fn collect_variant_field_patterns<'a>(
    patterns: &[&'a TypedPattern],
    enum_name: &str,
    variant_name: &str,
    fields: &mut Vec<Vec<&'a TypedPattern>>,
) -> bool {
    let mut found = false;
    for pattern in patterns {
        match pattern {
            TypedPattern::EnumVariant {
                enum_name: pattern_enum,
                variant,
                fields: field_patterns,
            } if pattern_enum == enum_name && variant == variant_name => {
                found = true;
                for (index, field) in field_patterns.iter().enumerate() {
                    if index >= fields.len() {
                        fields.push(Vec::new());
                    }
                    fields[index].push(field);
                }
            }
            TypedPattern::Or(alternatives) => {
                let refs: Vec<&TypedPattern> = alternatives.iter().collect();
                let collected =
                    collect_variant_field_patterns(&refs, enum_name, variant_name, fields);
                found |= collected;
            }
            _ => {}
        }
    }
    found
}

fn patterns_cover_type(
    patterns: &[&TypedPattern],
    ty: &Ty,
    enums: &BTreeMap<String, EnumInfo>,
    depth: usize,
) -> bool {
    if depth > 16
        || patterns
            .iter()
            .any(|pattern| pattern_is_irrefutable(pattern))
    {
        return true;
    }
    match ty {
        Ty::Bool => {
            let mut seen = (false, false);
            for pattern in patterns {
                collect_typed_bool_patterns(pattern, &mut seen);
            }
            seen.0 && seen.1
        }
        Ty::Enum(name) | Ty::Generic(name, _) => {
            let Some(info) = enums.get(name) else {
                return false;
            };
            info.variants.iter().all(|variant| {
                let mut fields: Vec<Vec<&TypedPattern>> =
                    (0..variant.fields.len()).map(|_| Vec::new()).collect();
                let found =
                    collect_variant_field_patterns(patterns, name, &variant.name, &mut fields);
                if !found {
                    return false;
                }
                variant.fields.iter().enumerate().all(|(index, field_ty)| {
                    patterns_cover_type(&fields[index], field_ty, enums, depth + 1)
                })
            })
        }
        // Struct payloads need field-level aggregation; wildcard/binding is
        // required until that analysis is implemented.
        _ => false,
    }
}

fn match_arms_cover_variant(
    arms: &[&TypedPattern],
    enum_name: &str,
    variant: &VariantInfo,
    enums: &BTreeMap<String, EnumInfo>,
) -> bool {
    let mut fields: Vec<Vec<&TypedPattern>> =
        (0..variant.fields.len()).map(|_| Vec::new()).collect();
    if !collect_variant_field_patterns(arms, enum_name, &variant.name, &mut fields) {
        return false;
    }
    variant
        .fields
        .iter()
        .enumerate()
        .all(|(index, field_ty)| patterns_cover_type(&fields[index], field_ty, enums, 0))
}

fn collect_typed_bool_patterns(pattern: &TypedPattern, seen: &mut (bool, bool)) {
    match pattern {
        TypedPattern::Bool(value) => {
            if *value {
                seen.1 = true;
            } else {
                seen.0 = true;
            }
        }
        TypedPattern::Or(alternatives) => {
            for alternative in alternatives {
                collect_typed_bool_patterns(alternative, seen);
            }
        }
        _ => {}
    }
}

fn collect_typed_enum_variants(
    pattern: &TypedPattern,
    enum_name: &str,
    seen: &mut BTreeSet<String>,
) {
    match pattern {
        TypedPattern::EnumVariant {
            enum_name: pattern_enum,
            variant,
            ..
        } if pattern_enum == enum_name => {
            seen.insert(variant.clone());
        }
        TypedPattern::Or(alternatives) => {
            for alternative in alternatives {
                collect_typed_enum_variants(alternative, enum_name, seen);
            }
        }
        _ => {}
    }
}

fn parse_int_literal_u128(raw: &str) -> Option<u128> {
    let value: String = raw.chars().filter(|ch| *ch != '_').collect();
    let (digits, radix) = if let Some(rest) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        (rest, 16)
    } else if let Some(rest) = value
        .strip_prefix("0b")
        .or_else(|| value.strip_prefix("0B"))
    {
        (rest, 2)
    } else if let Some(rest) = value
        .strip_prefix("0o")
        .or_else(|| value.strip_prefix("0O"))
    {
        (rest, 8)
    } else {
        (value.as_str(), 10)
    };
    let end = digits
        .find(|ch: char| !ch.is_digit(radix))
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    // The lexer consumes trailing alphanumerics as a possible integer suffix.
    // Only a known suffix may follow the digits; silently truncating `0b102`
    // or `123abc` hides a typo and changes the program's meaning.
    let suffix = &digits[end..];
    if !suffix.is_empty()
        && !matches!(
            suffix,
            "i8" | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
        )
    {
        return None;
    }
    u128::from_str_radix(&digits[..end], radix).ok()
}
