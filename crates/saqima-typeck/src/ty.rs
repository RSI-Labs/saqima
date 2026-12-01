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
            Ty::Ref { mutable, inner, .. } => {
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

/// Whether two impl self-type patterns can describe the same concrete type.
///
/// Generic parameters are alpha-renamed and treated as unification variables.
/// Repeated parameters keep their equality constraint (`Pair<T, T>` does not
/// overlap `Pair<i32, bool>`), while an unconstrained parameter overlaps any
/// compatible concrete type.
pub fn impl_types_overlap(
    left: &Ty,
    left_generics: &[String],
    right: &Ty,
    right_generics: &[String],
) -> bool {
    let left = rename_impl_params(left, left_generics, "@left:");
    let right = rename_impl_params(right, right_generics, "@right:");
    let mut substitution = BTreeMap::new();
    unify_impl_types(&left, &right, &mut substitution)
}

/// Return true when one impl pattern is a strict specialization of the other.
///
/// `general` covers `specific` when every concrete type matched by `specific`
/// is also matched by `general`. Exactly one direction must hold for a valid
/// specialization; equivalent patterns and unordered overlaps are conflicts.
pub fn impl_allows_specialization(
    left: &Ty,
    left_generics: &[String],
    right: &Ty,
    right_generics: &[String],
) -> bool {
    let left_covers_right = impl_covers(left, left_generics, right, right_generics);
    let right_covers_left = impl_covers(right, right_generics, left, left_generics);
    left_covers_right != right_covers_left
}

pub fn impl_covers(
    general: &Ty,
    general_generics: &[String],
    specific: &Ty,
    specific_generics: &[String],
) -> bool {
    let general = rename_impl_params(general, general_generics, "@general:");
    let specific = rename_impl_params(specific, specific_generics, "@specific:");
    let mut substitution = BTreeMap::new();
    match_impl_pattern(&general, &specific, &mut substitution)
}

fn match_impl_pattern(
    general: &Ty,
    specific: &Ty,
    substitution: &mut BTreeMap<String, Ty>,
) -> bool {
    match general {
        Ty::Param(name) if name.starts_with("@general:") => {
            if let Some(bound) = substitution.get(name) {
                return bound == specific;
            }
            if contains_param(specific, name) {
                return false;
            }
            substitution.insert(name.clone(), specific.clone());
            true
        }
        Ty::Param(name) => matches!(specific, Ty::Param(other) if other == name),
        Ty::Unit => matches!(specific, Ty::Unit),
        Ty::Bool => matches!(specific, Ty::Bool),
        Ty::I8 => matches!(specific, Ty::I8),
        Ty::I16 => matches!(specific, Ty::I16),
        Ty::I32 => matches!(specific, Ty::I32),
        Ty::I64 => matches!(specific, Ty::I64),
        Ty::I128 => matches!(specific, Ty::I128),
        Ty::U8 => matches!(specific, Ty::U8),
        Ty::U16 => matches!(specific, Ty::U16),
        Ty::U32 => matches!(specific, Ty::U32),
        Ty::U64 => matches!(specific, Ty::U64),
        Ty::U128 => matches!(specific, Ty::U128),
        Ty::Usize => matches!(specific, Ty::Usize),
        Ty::Isize => matches!(specific, Ty::Isize),
        Ty::F32 => matches!(specific, Ty::F32),
        Ty::F64 => matches!(specific, Ty::F64),
        Ty::Char => matches!(specific, Ty::Char),
        Ty::String => matches!(specific, Ty::String),
        Ty::Str => matches!(specific, Ty::Str),
        Ty::Never => matches!(specific, Ty::Never),
        Ty::Error => matches!(specific, Ty::Error),
        Ty::Struct(name) => matches!(specific, Ty::Struct(other) if other == name),
        Ty::Enum(name) => matches!(specific, Ty::Enum(other) if other == name),
        Ty::Generic(name, args) => match specific {
            Ty::Generic(other, other_args) => {
                other == name
                    && args.len() == other_args.len()
                    && args.iter().zip(other_args).all(|(general, specific)| {
                        match_impl_pattern(general, specific, substitution)
                    })
            }
            _ => false,
        },
        Ty::Ref { mutable, inner, .. } => match specific {
            Ty::Ref {
                mutable: other_mut,
                inner: other_inner,
                ..
            } => mutable == other_mut && match_impl_pattern(inner, other_inner, substitution),
            _ => false,
        },
        Ty::Ptr { mutable, inner } => match specific {
            Ty::Ptr {
                mutable: other_mut,
                inner: other_inner,
            } => mutable == other_mut && match_impl_pattern(inner, other_inner, substitution),
            _ => false,
        },
        Ty::Task(inner) => match specific {
            Ty::Task(other) => match_impl_pattern(inner, other, substitution),
            _ => false,
        },
        Ty::Array(element, length) => match specific {
            Ty::Array(other, other_length) => {
                length == other_length && match_impl_pattern(element, other, substitution)
            }
            _ => false,
        },
        Ty::Fn { params, ret } => match specific {
            Ty::Fn {
                params: other_params,
                ret: other_ret,
            } => {
                params.len() == other_params.len()
                    && params.iter().zip(other_params).all(|(general, specific)| {
                        match_impl_pattern(general, specific, substitution)
                    })
                    && match_impl_pattern(ret, other_ret, substitution)
            }
            _ => false,
        },
        Ty::Dyn { .. } => general == specific,
    }
}

fn rename_impl_params(ty: &Ty, generics: &[String], prefix: &str) -> Ty {
    match ty {
        Ty::Param(name) => {
            if generics.iter().any(|param| param == name) {
                Ty::Param(format!("{prefix}{name}"))
            } else {
                Ty::Param(name.clone())
            }
        }
        Ty::Ref { mutable, inner } => Ty::Ref {
            mutable: *mutable,
            inner: Box::new(rename_impl_params(inner, generics, prefix)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(rename_impl_params(inner, generics, prefix)),
        },
        Ty::Task(inner) => Ty::Task(Box::new(rename_impl_params(inner, generics, prefix))),
        Ty::Array(element, length) => Ty::Array(
            Box::new(rename_impl_params(element, generics, prefix)),
            *length,
        ),
        Ty::Generic(name, args) => Ty::Generic(
            name.clone(),
            args.iter()
                .map(|arg| rename_impl_params(arg, generics, prefix))
                .collect(),
        ),
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| rename_impl_params(param, generics, prefix))
                .collect(),
            ret: Box::new(rename_impl_params(ret, generics, prefix)),
        },
        Ty::Dyn { traits, bindings } => Ty::Dyn {
            traits: traits.clone(),
            bindings: bindings
                .iter()
                .map(|(key, binding)| {
                    (
                        key.clone(),
                        DynBinding {
                            args: binding
                                .args
                                .iter()
                                .map(|arg| rename_impl_params(arg, generics, prefix))
                                .collect(),
                            ty: rename_impl_params(&binding.ty, generics, prefix),
                        },
                    )
                })
                .collect(),
        },
        other => other.clone(),
    }
}

fn unify_impl_types(left: &Ty, right: &Ty, substitution: &mut BTreeMap<String, Ty>) -> bool {
    match (left, right) {
        (Ty::Param(left), Ty::Param(right)) if left == right => true,
        (Ty::Param(name), ty) | (ty, Ty::Param(name)) => {
            if let Some(bound) = substitution.get(name).cloned() {
                return unify_impl_types(&bound, ty, substitution);
            }
            if contains_param(ty, name) {
                return false;
            }
            substitution.insert(name.clone(), ty.clone());
            true
        }
        (Ty::Unit, Ty::Unit)
        | (Ty::Bool, Ty::Bool)
        | (Ty::I8, Ty::I8)
        | (Ty::I16, Ty::I16)
        | (Ty::I32, Ty::I32)
        | (Ty::I64, Ty::I64)
        | (Ty::I128, Ty::I128)
        | (Ty::U8, Ty::U8)
        | (Ty::U16, Ty::U16)
        | (Ty::U32, Ty::U32)
        | (Ty::U64, Ty::U64)
        | (Ty::U128, Ty::U128)
        | (Ty::Usize, Ty::Usize)
        | (Ty::Isize, Ty::Isize)
        | (Ty::F32, Ty::F32)
        | (Ty::F64, Ty::F64)
        | (Ty::Char, Ty::Char)
        | (Ty::String, Ty::String)
        | (Ty::Str, Ty::Str)
        | (Ty::Never, Ty::Never) => true,
        (Ty::Struct(left), Ty::Struct(right)) => left == right,
        (Ty::Enum(left), Ty::Enum(right)) => left == right,
        (Ty::Generic(left_name, left_args), Ty::Generic(right_name, right_args)) => {
            left_name == right_name
                && left_args.len() == right_args.len()
                && left_args
                    .iter()
                    .zip(right_args)
                    .all(|(left, right)| unify_impl_types(left, right, substitution))
        }
        (
            Ty::Ref {
                mutable: left_mut,
                inner: left_inner,
                ..
            },
            Ty::Ref {
                mutable: right_mut,
                inner: right_inner,
                ..
            },
        ) => left_mut == right_mut && unify_impl_types(left_inner, right_inner, substitution),
        (
            Ty::Ptr {
                mutable: left_mut,
                inner: left_inner,
            },
            Ty::Ptr {
                mutable: right_mut,
                inner: right_inner,
            },
        ) => left_mut == right_mut && unify_impl_types(left_inner, right_inner, substitution),
        (Ty::Task(left), Ty::Task(right)) => unify_impl_types(left, right, substitution),
        (Ty::Array(left_element, left_len), Ty::Array(right_element, right_len)) => {
            left_len == right_len && unify_impl_types(left_element, right_element, substitution)
        }
        (
            Ty::Fn {
                params: left_params,
                ret: left_ret,
            },
            Ty::Fn {
                params: right_params,
                ret: right_ret,
            },
        ) => {
            left_params.len() == right_params.len()
                && left_params
                    .iter()
                    .zip(right_params)
                    .all(|(left, right)| unify_impl_types(left, right, substitution))
                && unify_impl_types(left_ret, right_ret, substitution)
        }
        (
            Ty::Dyn {
                traits: left_traits,
                bindings: left_bindings,
            },
            Ty::Dyn {
                traits: right_traits,
                bindings: right_bindings,
            },
        ) => {
            left_traits == right_traits
                && left_bindings.len() == right_bindings.len()
                && left_bindings.iter().all(|(key, left)| {
                    right_bindings.get(key).is_some_and(|right| {
                        left.args.len() == right.args.len()
                            && left
                                .args
                                .iter()
                                .zip(&right.args)
                                .all(|(left, right)| unify_impl_types(left, right, substitution))
                            && unify_impl_types(&left.ty, &right.ty, substitution)
                    })
                })
        }
        _ => false,
    }
}

fn contains_param(ty: &Ty, name: &str) -> bool {
    match ty {
        Ty::Param(candidate) => candidate == name,
        Ty::Ref { inner, .. } | Ty::Ptr { inner, .. } | Ty::Task(inner) | Ty::Array(inner, _) => {
            contains_param(inner, name)
        }
        Ty::Generic(_, args) => args.iter().any(|arg| contains_param(arg, name)),
        Ty::Fn { params, ret } => {
            params.iter().any(|param| contains_param(param, name)) || contains_param(ret, name)
        }
        Ty::Dyn { bindings, .. } => bindings.values().any(|binding| {
            binding.args.iter().any(|arg| contains_param(arg, name))
                || contains_param(&binding.ty, name)
        }),
        _ => false,
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}
