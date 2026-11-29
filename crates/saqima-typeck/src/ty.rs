use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// A resolved Saqima type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DynBinding {
    /// GAT arguments; empty for a non-generic associated type.
    pub args: Vec<Ty>,
    pub ty: Ty,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Ty {
    Unit,
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    Usize,
    Isize,
    F32,
    F64,
    Char,
    String,
    Str,
    Array(Box<Ty>, usize),
    Struct(String),
    Enum(String),
    Generic(String, Vec<Ty>),
    Dyn {
        traits: BTreeSet<String>,
        bindings: BTreeMap<String, DynBinding>,
    },
    Task(Box<Ty>),
    Ref {
        mutable: bool,
        inner: Box<Ty>,
    },
    Ptr {
        mutable: bool,
        inner: Box<Ty>,
    },
    Fn {
        params: Vec<Ty>,
        ret: Box<Ty>,
    },
    Param(String),
    Never,
    Error,
}

impl Ty {
    pub fn is_numeric(&self) -> bool {
        self.is_integer() || self.is_float()
    }

    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Ty::I8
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
        )
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Ty::F32 | Ty::F64)
    }

    /// Types that are implicitly copyable without a move.
    ///
    /// Structs and enums are handled by the checker, which knows their fields.
    pub fn is_scalar_copy(&self) -> bool {
        matches!(
            self,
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
                | Ty::Ref { .. }
                | Ty::Ptr { .. }
                | Ty::Fn { .. }
                | Ty::Never
                | Ty::Error
        )
    }

    pub fn display(&self) -> String {
        match self {
            Ty::Unit => "()".to_string(),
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
            Ty::String => "String".to_string(),
            Ty::Str => "str".to_string(),
            Ty::Array(element, len) => format!("[{}; {}]", element.display(), len),
            Ty::Struct(name) => name.clone(),
            Ty::Enum(name) => name.clone(),
            Ty::Generic(name, args) => format!(
                "{}<{}>",
                name,
                args.iter().map(Ty::display).collect::<Vec<_>>().join(", ")
            ),
            Ty::Dyn { traits, bindings } => {
                let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
                for key in bindings.keys() {
                    if let Some((_, assoc)) = key.split_once("::") {
                        *counts.entry(assoc).or_insert(0) += 1;
                    }
                }
                let parts = traits
                    .iter()
                    .map(|trait_name| {
                        let prefix = format!("{trait_name}::");
                        let mut associated = bindings
                            .iter()
                            .filter_map(|(key, binding)| {
                                key.strip_prefix(&prefix).map(|name| {
                                    if counts.get(name).copied().unwrap_or(0) > 1 {
                                        format!("{trait_name}::{name} = {}", binding.ty.display())
                                    } else {
                                        format!("{name} = {}", binding.ty.display())
                                    }
                                })
                            })
                            .collect::<Vec<_>>();
                        associated.sort();
                        if associated.is_empty() {
                            trait_name.clone()
                        } else {
                            format!("{trait_name}<{}>", associated.join(", "))
                        }
                    })
                    .collect::<Vec<_>>();
                format!("dyn {}", parts.join(" + "))
            }
            Ty::Task(inner) => format!("Task<{}>", inner.display()),
            Ty::Ref { mutable, inner } => {
                if *mutable {
                    format!("&mut {}", inner.display())
                } else {
                    format!("&{}", inner.display())
                }
            }
            Ty::Ptr { mutable, inner } => {
                if *mutable {
                    format!("*mut {}", inner.display())
                } else {
                    format!("*const {}", inner.display())
                }
            }
            Ty::Fn { params, ret } => format!(
                "fn({}) -> {}",
                params
                    .iter()
                    .map(Ty::display)
                    .collect::<Vec<_>>()
                    .join(", "),
                ret.display()
            ),
            Ty::Param(name) => name.clone(),
            Ty::Never => "!".to_string(),
            Ty::Error => "<error>".to_string(),
        }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}
