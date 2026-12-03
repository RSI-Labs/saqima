use saqima_ast::{Attribute, EnumDef, FnDef, Item, Module, StructDef, TraitDef, Visibility};
use saqima_common::{
    hash_bytes, hash_canonical_json, ContentHash, Hash, INTERFACE_FORMAT_VERSION, LANGUAGE_EDITION,
    MODULE_ABI_VERSION,
};
use serde::{Deserialize, Serialize};

use crate::format::{
    format_expr_summary, format_fn_signature, format_generics, format_path, format_type,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    Opaque,
    Frozen,
    Packed,
    /// Explicit C-compatible field order/alignment (`#[repr(C)]`).
    C,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceField {
    pub name: String,
    pub ty: String,
    pub public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceEnumVariant {
    pub name: String,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceParam {
    pub name: String,
    pub ty: String,
    pub is_self: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceDependency {
    pub path: String,
    pub interface_hash: Option<ContentHash>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InterfaceItem {
    Struct {
        name: String,
        layout: LayoutMode,
        generics: Vec<String>,
        fields: Vec<InterfaceField>,
    },
    Enum {
        name: String,
        generics: Vec<String>,
        variants: Vec<InterfaceEnumVariant>,
    },
    Function {
        name: String,
        signature: String,
        is_async: bool,
        generics: Vec<String>,
        params: Vec<InterfaceParam>,
        ret: Option<String>,
        effects: Vec<String>,
    },
    Trait {
        name: String,
        generics: Vec<String>,
        supertraits: Vec<String>,
        assoc_types: Vec<String>,
        methods: Vec<String>,
    },
    Effect {
        name: String,
        methods: Vec<String>,
    },
    Impl {
        trait_path: Option<String>,
        self_ty: String,
        methods: Vec<String>,
        /// Associated type bindings formatted as `Item = i32` or
        /// `Item<T> = Vec<T>`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        assoc_types: Vec<String>,
    },
    Const {
        name: String,
        ty: String,
        /// Canonical source summary of the value.  Two public constants with
        /// the same type but different values must not share an interface hash.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
    TypeAlias {
        name: String,
        ty: String,
    },
}

impl InterfaceItem {
    pub fn sort_key(&self) -> String {
        match self {
            InterfaceItem::Struct { name, .. } => format!("0:struct:{name}"),
            InterfaceItem::Enum { name, .. } => format!("1:enum:{name}"),
            InterfaceItem::Function { name, .. } => format!("2:fn:{name}"),
            InterfaceItem::Trait { name, .. } => format!("3:trait:{name}"),
            InterfaceItem::Effect { name, .. } => format!("4:effect:{name}"),
            InterfaceItem::Impl {
                trait_path,
                self_ty,
                ..
            } => format!("5:impl:{}:{}", trait_path.as_deref().unwrap_or(""), self_ty),
            InterfaceItem::Const { name, .. } => format!("6:const:{name}"),
            InterfaceItem::TypeAlias { name, .. } => format!("7:type:{name}"),
        }
    }
}

/// The public, immutable description of a module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleInterface {
    pub format_version: u32,
    pub module: String,
    pub language_edition: String,
    pub module_abi_version: u32,
    pub runtime_abi_requirements: Vec<String>,
    pub dependencies: Vec<InterfaceDependency>,
    pub imports: Vec<String>,
    pub items: Vec<InterfaceItem>,
}

impl ModuleInterface {
    pub fn from_ast(module: &Module) -> Self {
        let mut items = Vec::new();
        let mut runtime_abi_requirements = Vec::new();

        for item in &module.items {
            match item {
                Item::Struct(definition) if definition.vis == Visibility::Public => {
                    items.push(struct_item(definition));
                }
                Item::Enum(definition) if definition.vis == Visibility::Public => {
                    items.push(enum_item(definition));
                }
                Item::Fn(function) if function.vis == Visibility::Public => {
                    if function.is_async {
                        runtime_abi_requirements.push("async".to_string());
                    }
                    if !function.effects.is_empty() {
                        runtime_abi_requirements.push("effects".to_string());
                    }
                    items.push(function_item(function));
                }
                Item::Trait(definition) if definition.vis == Visibility::Public => {
                    items.push(trait_item(definition));
                }
                Item::Effect(definition) if definition.vis == Visibility::Public => {
                    runtime_abi_requirements.push("effects".to_string());
                    items.push(InterfaceItem::Effect {
                        name: definition.name.name.clone(),
                        methods: definition.methods.iter().map(format_fn_signature).collect(),
                    });
                }
                Item::Impl(definition) => {
                    // Trait impl methods are part of the trait contract and are
                    // callable wherever the trait is visible, even without an
                    // explicit `pub` on the method. Inherent impl methods keep
                    // explicit visibility.
                    let is_trait_impl = definition.trait_path.is_some();
                    let methods: Vec<_> = definition
                        .items
                        .iter()
                        .filter_map(|item| match item {
                            Item::Fn(function)
                                if is_trait_impl || function.vis == Visibility::Public =>
                            {
                                Some(format_fn_signature(function))
                            }
                            _ => None,
                        })
                        .collect();
                    let assoc_types: Vec<_> = definition
                        .items
                        .iter()
                        .filter_map(|item| match item {
                            Item::TypeAlias(alias) if definition.trait_path.is_some() => {
                                Some(format!(
                                    "{}{} = {}",
                                    alias.name.name,
                                    format_generics(&alias.generics),
                                    format_type(&alias.ty)
                                ))
                            }
                            _ => None,
                        })
                        .collect();
                    if definition.trait_path.is_some()
                        || !methods.is_empty()
                        || !assoc_types.is_empty()
                    {
                        items.push(InterfaceItem::Impl {
                            trait_path: definition.trait_path.as_ref().map(format_path),
                            self_ty: format_type(&definition.self_ty),
                            methods,
                            assoc_types,
                        });
                    }
                }
                Item::Const(definition) if definition.vis == Visibility::Public => {
                    items.push(InterfaceItem::Const {
                        name: definition.name.name.clone(),
                        ty: format_type(&definition.ty),
                        value: Some(format_expr_summary(&definition.value)),
                    });
                }
                Item::TypeAlias(definition) if definition.vis == Visibility::Public => {
                    items.push(InterfaceItem::TypeAlias {
                        name: definition.name.name.clone(),
                        ty: format_type(&definition.ty),
                    });
                }
                _ => {}
            }
        }

        let imports: Vec<String> = module.imports.iter().map(format_import).collect();
        let mut dependencies: Vec<InterfaceDependency> = module
            .imports
            .iter()
            .map(|import| InterfaceDependency {
                path: import.path.as_string(),
                interface_hash: None,
            })
            .collect();
        dependencies.sort_by(|a, b| a.path.cmp(&b.path));
        dependencies.dedup_by(|a, b| a.path == b.path);
        runtime_abi_requirements.sort();
        runtime_abi_requirements.dedup();

        Self {
            format_version: INTERFACE_FORMAT_VERSION,
            module: module.name.as_dotted_string(),
            language_edition: LANGUAGE_EDITION.to_string(),
            module_abi_version: MODULE_ABI_VERSION,
            runtime_abi_requirements,
            dependencies,
            imports,
            items,
        }
    }

    /// Return a clone with all unordered collections sorted.
    ///
    /// Field order, variant order, parameter order and generic bounds remain
    /// significant. Only item order and dependency/import order are erased.
    pub fn canonicalized(&self) -> Self {
        let mut canonical = self.clone();
        canonical.items.sort_by_key(InterfaceItem::sort_key);
        canonical.dependencies.sort_by(|a, b| a.path.cmp(&b.path));
        canonical.imports.sort();
        canonical.runtime_abi_requirements.sort();
        canonical.runtime_abi_requirements.dedup();
        canonical
    }

    /// The stable public identity of this interface.
    pub fn interface_hash(&self) -> Hash {
        hash_canonical_json(&self.canonicalized()).expect("interface JSON must serialize")
    }

    pub fn interface_content_hash(&self) -> ContentHash {
        ContentHash::new(self.interface_hash())
    }

    /// Hash of the original source bytes. This is an implementation identity,
    /// not an interface identity.
    pub fn source_hash(source: &str) -> ContentHash {
        ContentHash::new(hash_bytes(source.as_bytes()))
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(&self.canonicalized())
    }

    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.canonicalized())
    }

    pub fn from_json(value: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(value)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(&self.canonicalized())
    }

    pub fn from_bytes(value: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(value)
    }
}

fn format_import(import: &saqima_ast::Import) -> String {
    let mut value = import.path.as_string();
    if !import.items.is_empty() {
        value.push_str("::{");
        value.push_str(
            &import
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        );
        value.push('}');
    }
    if let Some(alias) = &import.alias {
        value.push_str(" as ");
        value.push_str(&alias.name);
    }
    value
}

fn layout_mode(attrs: &[Attribute]) -> LayoutMode {
    for attr in attrs {
        if attr.name == "repr" {
            if attr.args.iter().any(|arg| arg == "frozen") {
                return LayoutMode::Frozen;
            }
            if attr.args.iter().any(|arg| arg == "packed") {
                return LayoutMode::Packed;
            }
            if attr.args.iter().any(|arg| arg == "C") {
                return LayoutMode::C;
            }
        }
    }
    LayoutMode::Opaque
}

fn struct_item(definition: &StructDef) -> InterfaceItem {
    let layout = layout_mode(&definition.attrs);
    let mut fields: Vec<InterfaceField> = definition
        .fields
        .iter()
        .filter(|field| {
            matches!(layout, LayoutMode::Frozen | LayoutMode::C) || field.vis == Visibility::Public
        })
        .map(|field| InterfaceField {
            name: field.name.name.clone(),
            ty: format_type(&field.ty),
            public: field.vis == Visibility::Public,
        })
        .collect();

    for (index, ty) in definition.tuple_fields.iter().enumerate() {
        fields.push(InterfaceField {
            name: index.to_string(),
            ty: format_type(ty),
            public: true,
        });
    }

    InterfaceItem::Struct {
        name: definition.name.name.clone(),
        layout,
        generics: definition
            .generics
            .iter()
            .map(crate::format::format_generic_param)
            .collect(),
        fields,
    }
}

fn enum_item(definition: &EnumDef) -> InterfaceItem {
    InterfaceItem::Enum {
        name: definition.name.name.clone(),
        generics: definition
            .generics
            .iter()
            .map(crate::format::format_generic_param)
            .collect(),
        variants: definition
            .variants
            .iter()
            .map(|variant| InterfaceEnumVariant {
                name: variant.name.name.clone(),
                fields: match &variant.fields {
                    saqima_ast::VariantFields::Unit => Vec::new(),
                    saqima_ast::VariantFields::Tuple(types) => {
                        types.iter().map(format_type).collect()
                    }
                    saqima_ast::VariantFields::Struct(fields) => fields
                        .iter()
                        .map(|field| format!("{}: {}", field.name.name, format_type(&field.ty)))
                        .collect(),
                },
            })
            .collect(),
    }
}

fn function_item(function: &FnDef) -> InterfaceItem {
    InterfaceItem::Function {
        name: function.name.name.clone(),
        signature: format_fn_signature(function),
        is_async: function.is_async,
        generics: function
            .generics
            .iter()
            .map(crate::format::format_generic_param)
            .collect(),
        params: function
            .params
            .iter()
            .map(|param| InterfaceParam {
                name: param.name.name.clone(),
                ty: format_type(&param.ty),
                is_self: param.is_self,
            })
            .collect(),
        ret: function.ret.as_ref().map(format_type),
        effects: function.effects.iter().map(format_path).collect(),
    }
}

fn trait_item(definition: &TraitDef) -> InterfaceItem {
    InterfaceItem::Trait {
        name: definition.name.name.clone(),
        generics: definition
            .generics
            .iter()
            .map(crate::format::format_generic_param)
            .collect(),
        supertraits: definition.supertraits.iter().map(format_path).collect(),
        assoc_types: definition
            .assoc_types
            .iter()
            .map(|item| format!("{}{}", item.name.name, format_generics(&item.generics)))
            .collect(),
        methods: definition.methods.iter().map(format_fn_signature).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saqima_parser::parse_module;

    fn interface(source: &str) -> ModuleInterface {
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        ModuleInterface::from_ast(&output.module.expect("module"))
    }

    #[test]
    fn private_items_never_leak() {
        let interface = interface(
            r#"
            module demo;
            struct Hidden { x: i32 }
            pub struct Visible { pub x: i32, secret: i32 }
            pub fn public(x: i32) -> i32 { x }
            fn private() {}
            "#,
        );
        assert_eq!(interface.items.len(), 2);
        assert!(matches!(
            &interface.items[0],
            InterfaceItem::Struct { name, .. } if name == "Visible"
        ));
        assert!(matches!(
            &interface.items[1],
            InterfaceItem::Function { name, .. } if name == "public"
        ));
        match &interface.items[0] {
            InterfaceItem::Struct { fields, .. } => {
                assert_eq!(fields.len(), 1);
                assert_eq!(fields[0].name, "x");
            }
            other => panic!("unexpected item: {other:?}"),
        }
    }

    #[test]
    fn private_body_changes_do_not_change_the_interface_hash() {
        let a = interface("module demo; pub fn f(x: i32) -> i32 { let y = x + 1; y }");
        let b = interface("module demo; pub fn f(x: i32) -> i32 { let y = x * 42; y }");
        assert_eq!(a.interface_hash(), b.interface_hash());
    }

    #[test]
    fn public_signature_changes_do_change_the_interface_hash() {
        let a = interface("module demo; pub fn f(x: i32) -> i32 { x }");
        let b = interface("module demo; pub fn f(x: i64) -> i64 { x }");
        assert_ne!(a.interface_hash(), b.interface_hash());
    }

    #[test]
    fn item_order_is_irrelevant() {
        let a = interface("module demo; pub fn a() {} pub fn b() {}");
        let b = interface("module demo; pub fn b() {} pub fn a() {}");
        assert_eq!(a.interface_hash(), b.interface_hash());
    }

    #[test]
    fn imports_are_part_of_the_interface() {
        let a = interface("module demo; import std.io; pub fn f() {}");
        let b = interface("module demo; pub fn f() {}");
        assert_ne!(a.interface_hash(), b.interface_hash());
    }

    #[test]
    fn async_and_effects_are_part_of_the_interface() {
        let sync = interface("module demo; pub fn f() -> i32 { 1 }");
        let async_fn = interface("module demo; pub async fn f() -> i32 { 1 }");
        let effectful = interface("module demo; pub fn f() -> i32 !{Network} { 1 }");
        assert_ne!(sync.interface_hash(), async_fn.interface_hash());
        assert_ne!(sync.interface_hash(), effectful.interface_hash());
    }

    #[test]
    fn frozen_field_order_is_significant() {
        let a = interface("module demo; #[repr(frozen)] pub struct P { pub x: i32, pub y: i32 }");
        let b = interface("module demo; #[repr(frozen)] pub struct P { pub y: i32, pub x: i32 }");
        assert_ne!(a.interface_hash(), b.interface_hash());
    }

    #[test]
    fn json_roundtrip_preserves_identity() {
        let interface =
            interface("module demo; pub struct P { pub x: i32 } pub fn f(p: &P) -> i32 { p.x }");
        let json = interface.to_json().unwrap();
        let decoded = ModuleInterface::from_json(&json).unwrap();
        assert_eq!(interface.interface_hash(), decoded.interface_hash());
        assert_eq!(interface, decoded);
    }
}
