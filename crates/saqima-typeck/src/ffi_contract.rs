//! Ownership and safety contracts for C ABI functions.
//!
//! Exporters annotate parameters and results with explicit transfer semantics:
//!
//! ```text
//! #[ownership(value = borrow_shared, ret = copy)]
//! #[safety("value must be a valid NUL-terminated string")]
//! pub extern "C" fn length(value: String) -> i32
//! ```
//!
//! The contract is mandatory for exported definitions whose parameters or
//! result are not C-copy scalars. Declarations may omit it for compatibility
//! with generated C header bindings, but when present it is validated too.

use std::collections::BTreeMap;

use saqima_ast::{Attribute, FnDef};
use serde::{Deserialize, Serialize};

use crate::Ty;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipKind {
    Copy,
    Transfer,
    BorrowShared,
    BorrowMut,
    OpaqueHandle,
    RuntimeOwned,
}

impl OwnershipKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "copy" => Some(Self::Copy),
            "transfer" | "move" => Some(Self::Transfer),
            "borrow_shared" | "shared" | "borrow" => Some(Self::BorrowShared),
            "borrow_mut" | "mutable" => Some(Self::BorrowMut),
            "opaque_handle" | "opaque" => Some(Self::OpaqueHandle),
            "runtime_owned" | "owned" => Some(Self::RuntimeOwned),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Transfer => "transfer",
            Self::BorrowShared => "borrow_shared",
            Self::BorrowMut => "borrow_mut",
            Self::OpaqueHandle => "opaque_handle",
            Self::RuntimeOwned => "runtime_owned",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FfiContract {
    /// One contract per parameter, in declaration order.
    pub params: Vec<OwnershipKind>,
    /// Ownership of the returned value.
    pub ret: OwnershipKind,
    /// Caller obligations for unsafe or pointer-bearing functions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety: Option<String>,
}

impl FfiContract {
    pub fn default_for(params: &[Ty], ret: &Ty) -> Self {
        Self {
            params: params.iter().map(default_kind).collect(),
            ret: default_kind(ret),
            safety: None,
        }
    }
}

fn default_kind(ty: &Ty) -> OwnershipKind {
    if is_ffi_copy(ty) {
        OwnershipKind::Copy
    } else {
        OwnershipKind::RuntimeOwned
    }
}

fn is_ffi_copy(ty: &Ty) -> bool {
    match ty {
        Ty::Unit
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
        | Ty::F64 => true,
        // Function pointers are trivial values regardless of their signature.
        Ty::Fn { .. } => true,
        _ => false,
    }
}

fn is_pointer_like(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::String | Ty::Str | Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. }
    )
}

fn kind_allows(kind: OwnershipKind, ty: &Ty) -> bool {
    match kind {
        OwnershipKind::Copy => is_ffi_copy(ty),
        OwnershipKind::Transfer => matches!(ty, Ty::String | Ty::Ptr { .. }),
        OwnershipKind::BorrowShared => matches!(
            ty,
            Ty::String | Ty::Str | Ty::Ref { mutable: false, .. } | Ty::Ptr { mutable: false, .. }
        ),
        OwnershipKind::BorrowMut => matches!(
            ty,
            Ty::Ref { mutable: true, .. } | Ty::Ptr { mutable: true, .. }
        ),
        OwnershipKind::OpaqueHandle => matches!(ty, Ty::Ptr { .. }),
        OwnershipKind::RuntimeOwned => matches!(
            ty,
            Ty::String | Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Task(_)
        ),
    }
}

struct RawContract {
    params: Vec<Option<OwnershipKind>>,
    ret: Option<OwnershipKind>,
    safety: Option<String>,
    has_ownership: bool,
}

fn parse_raw(function: &FnDef, param_names: &[String]) -> Result<RawContract, String> {
    let mut contract = RawContract {
        params: vec![None; param_names.len()],
        ret: None,
        safety: None,
        has_ownership: false,
    };
    let mut seen_safety = false;
    for attribute in &function.attrs {
        match attribute.name.as_str() {
            "ownership" => {
                if contract.has_ownership {
                    return Err("duplicate `#[ownership]` attribute".to_string());
                }
                contract.has_ownership = true;
                let mut seen = BTreeMap::new();
                for arg in &attribute.args {
                    let Some((key, value)) = arg.split_once('=') else {
                        return Err(format!(
                            "malformed ownership contract `{arg}`; expected `name = kind`"
                        ));
                    };
                    let key = key.trim();
                    let kind = OwnershipKind::parse(value).ok_or_else(|| {
                        format!(
                            "unknown ownership kind `{}`; expected copy, transfer, borrow_shared, borrow_mut, opaque_handle or runtime_owned",
                            value.trim()
                        )
                    })?;
                    if seen.insert(key.to_string(), kind).is_some() {
                        return Err(format!("duplicate ownership entry for `{key}`"));
                    }
                    if matches!(key, "ret" | "return" | "result") {
                        contract.ret = Some(kind);
                        continue;
                    }
                    let index = param_names
                        .iter()
                        .position(|name| name == key)
                        .or_else(|| {
                            key.strip_prefix("arg")
                                .and_then(|index| index.parse::<usize>().ok())
                                .filter(|index| *index < param_names.len())
                        })
                        .ok_or_else(|| {
                            format!(
                                "ownership entry `{key}` does not name a parameter or return value"
                            )
                        })?;
                    contract.params[index] = Some(kind);
                }
            }
            "safety" => {
                if seen_safety {
                    return Err("duplicate `#[safety]` attribute".to_string());
                }
                seen_safety = true;
                let raw = attribute.args.join(", ");
                let text = unquote_attribute_string(raw.trim());
                let text = text.trim();
                if text.is_empty() {
                    return Err("`#[safety]` requires a non-empty description".to_string());
                }
                contract.safety = Some(text.to_string());
            }
            _ => {}
        }
    }
    Ok(contract)
}

fn unquote_attribute_string(value: &str) -> String {
    let Some(body) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return value.to_string();
    };
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('x') => {
                let digits: String = chars.by_ref().take(2).collect();
                if let Ok(code) = u8::from_str_radix(&digits, 16) {
                    out.push(code as char);
                } else {
                    out.push_str("\\x");
                    out.push_str(&digits);
                }
            }
            Some('u') if chars.peek() == Some(&'{') => {
                chars.next();
                let mut digits = String::new();
                for next in chars.by_ref() {
                    if next == '}' {
                        break;
                    }
                    digits.push(next);
                }
                if let Some(ch) = u32::from_str_radix(&digits, 16)
                    .ok()
                    .and_then(char::from_u32)
                {
                    out.push(ch);
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Validate the contract on a C ABI function after types are resolved.
///
/// `is_export` is true when the function has a body and exposes a C symbol.
/// Exported definitions must describe every non-copy parameter and result;
/// declarations may omit the attribute entirely for header-import
/// compatibility.
pub fn parse_contract(
    function: &FnDef,
    params: &[Ty],
    ret: &Ty,
    is_export: bool,
) -> Result<Option<FfiContract>, String> {
    let param_names: Vec<String> = function
        .params
        .iter()
        .map(|param| param.name.name.clone())
        .collect();
    let raw = parse_raw(function, &param_names)?;
    let has_contract = raw.has_ownership || raw.safety.is_some();
    if function.abi.as_deref() != Some("C") {
        if has_contract {
            return Err("ownership and safety contracts require a C ABI function".to_string());
        }
        return Ok(None);
    }
    if !has_contract {
        if is_export {
            let missing: Vec<&str> = params
                .iter()
                .enumerate()
                .filter(|(_, ty)| !is_ffi_copy(ty))
                .map(|(index, _)| param_names[index].as_str())
                .chain(std::iter::once("return").filter(|_| !is_ffi_copy(ret)))
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "C ABI export requires `#[ownership(...)]` for non-copy values: {}",
                    missing.join(", ")
                ));
            }
            if function.is_unsafe || params.iter().any(is_pointer_like) || is_pointer_like(ret) {
                return Err(
                    "C ABI export with unsafe or pointer-bearing values requires #[safety(\"...\")]"
                        .to_string(),
                );
            }
        }
        return Ok(None);
    }

    let mut kinds = Vec::with_capacity(params.len());
    for (index, ty) in params.iter().enumerate() {
        let Some(kind) = raw.params[index] else {
            if is_export && !is_ffi_copy(ty) {
                return Err(format!(
                    "C ABI parameter `{}` requires an ownership contract",
                    param_names[index]
                ));
            }
            kinds.push(default_kind(ty));
            continue;
        };
        if !kind_allows(kind, ty) {
            return Err(format!(
                "ownership contract `{}` is not valid for parameter `{}` of type `{}`",
                kind.as_str(),
                param_names[index],
                ty.display()
            ));
        }
        kinds.push(kind);
    }
    let ret_kind = match raw.ret {
        Some(kind) if kind_allows(kind, ret) => kind,
        Some(kind) => {
            return Err(format!(
                "ownership contract `{}` is not valid for return type `{}`",
                kind.as_str(),
                ret.display()
            ))
        }
        None if is_export && !is_ffi_copy(ret) => {
            return Err("C ABI return value requires an ownership contract".to_string())
        }
        None => default_kind(ret),
    };
    let needs_safety =
        function.is_unsafe || params.iter().any(is_pointer_like) || is_pointer_like(ret);
    if is_export && needs_safety && raw.safety.is_none() {
        return Err(
            "C ABI export with unsafe or pointer-bearing values requires #[safety(\"...\")]"
                .to_string(),
        );
    }
    Ok(Some(FfiContract {
        params: kinds,
        ret: ret_kind,
        safety: raw.safety,
    }))
}

/// Recover contract metadata for an interface/ABI descriptor without needing
/// the fully resolved type environment.
pub fn metadata_from_attributes(
    attrs: &[Attribute],
    param_names: &[String],
) -> Result<Option<FfiContract>, String> {
    let function = FnDef {
        name: saqima_ast::Ident::new("ffi_metadata", saqima_common::Span::empty(0)),
        vis: saqima_ast::Visibility::Public,
        is_async: false,
        abi: Some("C".to_string()),
        is_unsafe: false,
        generics: Vec::new(),
        params: Vec::new(),
        variadic: false,
        ret: None,
        effects: Vec::new(),
        where_clause: Vec::new(),
        contract: Default::default(),
        body: None,
        attrs: attrs.to_vec(),
        span: saqima_common::Span::empty(0),
    };
    let raw = parse_raw(&function, param_names)?;
    if !raw.has_ownership && raw.safety.is_none() {
        return Ok(None);
    }
    Ok(Some(FfiContract {
        params: raw
            .params
            .into_iter()
            .map(|kind| kind.unwrap_or(OwnershipKind::Copy))
            .collect(),
        ret: raw.ret.unwrap_or(OwnershipKind::Copy),
        safety: raw.safety,
    }))
}
