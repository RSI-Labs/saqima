//! C header generation for the `#[ffi(C)]` surface.
//!
//! Exported Saqima functions and imported `extern "C"` declarations share one
//! C namespace. The generator emits prototypes for both, with typedefs for
//! callback/function-pointer signatures and C default-compatible scalar or
//! pointer types.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use saqima_typeck::{FfiContract, OwnershipKind, Ty, TypedProgram};

struct HeaderFunction {
    name: String,
    params: Vec<Ty>,
    ret: Ty,
    variadic: bool,
    contract: Option<FfiContract>,
}

#[derive(Default)]
struct TypeGenerator {
    callback_names: BTreeMap<String, String>,
    typedefs: Vec<String>,
    next_callback: usize,
}

impl TypeGenerator {
    fn c_type(&mut self, ty: &Ty) -> Result<String, String> {
        self.c_type_with(ty, None)
    }

    fn c_type_with(&mut self, ty: &Ty, contract: Option<OwnershipKind>) -> Result<String, String> {
        Ok(match ty {
            Ty::I8 => "int8_t".to_string(),
            Ty::I16 => "int16_t".to_string(),
            Ty::I32 => "int32_t".to_string(),
            Ty::I64 => "int64_t".to_string(),
            Ty::U8 => "uint8_t".to_string(),
            Ty::U16 => "uint16_t".to_string(),
            Ty::U32 => "uint32_t".to_string(),
            Ty::U64 => "uint64_t".to_string(),
            Ty::Usize => "size_t".to_string(),
            Ty::Isize => "ptrdiff_t".to_string(),
            Ty::F32 => "float".to_string(),
            Ty::F64 => "double".to_string(),
            Ty::String | Ty::Str => {
                if contract == Some(OwnershipKind::Transfer) {
                    "char *".to_string()
                } else {
                    "const char *".to_string()
                }
            }
            Ty::Ptr { mutable, .. } | Ty::Ref { mutable, .. } => {
                if contract == Some(OwnershipKind::BorrowShared) {
                    "const void *".to_string()
                } else if *mutable {
                    "void *".to_string()
                } else {
                    "const void *".to_string()
                }
            }
            Ty::Fn { params, ret } => self.callback_typedef(params, ret)?,
            Ty::Unit => "void".to_string(),
            other => {
                return Err(format!(
                    "type `{}` cannot be represented in a C FFI header",
                    other.display()
                ))
            }
        })
    }

    fn callback_typedef(&mut self, params: &[Ty], ret: &Ty) -> Result<String, String> {
        let key = format!("{params:?}->{ret:?}");
        if let Some(name) = self.callback_names.get(&key) {
            return Ok(name.clone());
        }
        let name = format!("saq_callback_{}", self.next_callback);
        self.next_callback += 1;
        self.callback_names.insert(key, name.clone());
        let params = params
            .iter()
            .map(|ty| self.c_type(ty))
            .collect::<Result<Vec<_>, _>>()?
            .join(", ");
        let params = if params.is_empty() {
            "void".to_string()
        } else {
            params
        };
        let ret = self.c_type(ret)?;
        self.typedefs
            .push(format!("typedef {ret} (*{name})({params});"));
        Ok(name)
    }

    fn prototype(&mut self, function: &HeaderFunction) -> Result<String, String> {
        let ret_kind = function.contract.as_ref().map(|contract| contract.ret);
        let ret = self.c_type_with(&function.ret, ret_kind)?;
        let params = function
            .params
            .iter()
            .enumerate()
            .map(|(index, ty)| {
                let kind = function
                    .contract
                    .as_ref()
                    .and_then(|contract| contract.params.get(index).copied());
                Ok(format!("{} arg{index}", self.c_type_with(ty, kind)?))
            })
            .collect::<Result<Vec<_>, String>>()?
            .join(", ");
        let params = if params.is_empty() {
            "void".to_string()
        } else if function.variadic {
            format!("{params}, ...")
        } else {
            params
        };
        let mut prototype = String::new();
        if let Some(contract) = &function.contract {
            let params = contract
                .params
                .iter()
                .enumerate()
                .map(|(index, kind)| format!("arg{index}={}", kind.as_str()))
                .collect::<Vec<_>>()
                .join(", ");
            let safety = contract
                .safety
                .as_deref()
                .map(|text| format!("; safety: {}", text.replace("*/", "* /")))
                .unwrap_or_default();
            let _ = writeln!(
                prototype,
                "/* ownership: {params}; return={}{safety} */",
                contract.ret.as_str()
            );
        }
        prototype.push_str(&format!("{ret} {}({params});", function.name));
        Ok(prototype)
    }
}

fn add_function(
    functions: &mut BTreeMap<String, HeaderFunction>,
    name: &str,
    params: Vec<Ty>,
    ret: Ty,
    variadic: bool,
    contract: Option<FfiContract>,
) -> Result<(), String> {
    if let Some(existing) = functions.get(name) {
        if existing.params != params
            || existing.ret != ret
            || existing.variadic != variadic
            || existing.contract != contract
        {
            return Err(format!(
                "conflicting C FFI declarations for symbol `{name}`"
            ));
        }
        return Ok(());
    }
    functions.insert(
        name.to_string(),
        HeaderFunction {
            name: name.to_string(),
            params,
            ret,
            variadic,
            contract,
        },
    );
    Ok(())
}

fn sanitize_guard(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Generate a C header for exported `#[ffi(C)]` functions and imported
/// `extern "C"` declarations from one or more typed modules.
pub fn emit_c_header(programs: &[&TypedProgram]) -> Result<String, String> {
    let mut functions = BTreeMap::new();
    let mut modules = Vec::new();
    for program in programs {
        modules.push(program.module.clone());
        for function in program.functions.values() {
            if !function.is_ffi_export {
                continue;
            }
            add_function(
                &mut functions,
                &function.name,
                function
                    .params
                    .iter()
                    .map(|param| param.ty.clone())
                    .collect(),
                function.ret.clone(),
                false,
                function.ffi_contract.clone(),
            )?;
        }
        for (name, signature) in &program.ffi_functions {
            add_function(
                &mut functions,
                name,
                signature.params.clone(),
                signature.ret.clone(),
                signature.variadic,
                signature.ffi_contract.clone(),
            )?;
        }
    }
    modules.sort();
    modules.dedup();
    let guard = format!(
        "SAQIMA_{}_H",
        sanitize_guard(&modules.join("_")).trim_matches('_')
    );
    let mut generator = TypeGenerator::default();
    let mut prototypes = Vec::new();
    for function in functions.values() {
        prototypes.push(generator.prototype(function)?);
    }

    let mut out = String::new();
    out.push_str("/* Generated by Saqima. Do not edit. */\n");
    let _ = writeln!(out, "#ifndef {guard}");
    let _ = writeln!(out, "#define {guard}");
    out.push_str("\n#include <stdint.h>\n#include <stddef.h>\n\n");
    out.push_str("#ifdef __cplusplus\nextern \"C\" {\n#endif\n\n");
    for typedef in &generator.typedefs {
        out.push_str(typedef);
        out.push('\n');
    }
    if !generator.typedefs.is_empty() {
        out.push('\n');
    }
    for prototype in &prototypes {
        out.push_str(prototype);
        out.push('\n');
    }
    out.push_str("\n#ifdef __cplusplus\n}\n#endif\n\n");
    let _ = writeln!(out, "#endif /* {guard} */");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use saqima_parser::parse_module;
    use saqima_typeck::check_module;

    fn typed(source: &str) -> TypedProgram {
        let parsed = parse_module(source);
        assert!(parsed.errors.is_empty(), "parse: {:?}", parsed.errors);
        let checked = check_module(&parsed.module.expect("module"));
        assert!(
            checked.diagnostics.is_empty(),
            "typeck: {:?}",
            checked.diagnostics
        );
        checked.program.expect("typed program")
    }

    #[test]
    fn emits_ffi_exports_declarations_and_callbacks() {
        let program = typed(
            r#"
            module demo;
            #[ffi(C)]
            pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }
            #[ffi(C)]
            #[safety("callback must be a valid function pointer")]
            pub unsafe extern "C" fn apply(
                callback: fn(i32) -> i32,
                value: i32
            ) -> i32 {
                callback(value)
            }
            fn double(value: i32) -> i32 { value * 2 }
            #[ffi(C)]
            #[safety("returned callback is valid for the module lifetime")]
            pub unsafe extern "C" fn get_callback() -> fn(i32) -> i32 {
                double
            }
            #[ffi(C)]
            unsafe extern "C" fn printf(format: String, ...) -> i32;
            fn main() -> i32 { 0 }
            "#,
        );
        let header = emit_c_header(&[&program]).expect("header");
        assert!(header.contains("#ifndef SAQIMA_DEMO_H"));
        assert!(header.contains("#include <stdint.h>"));
        assert!(header.contains("#include <stddef.h>"));
        assert!(header.contains("extern \"C\" {"));
        assert!(header.contains("typedef int32_t (*saq_callback_0)(int32_t);"));
        assert!(header.contains("int32_t add(int32_t arg0, int32_t arg1);"));
        assert!(header.contains("int32_t apply(saq_callback_0 arg0, int32_t arg1);"));
        assert!(header.contains("saq_callback_0 get_callback(void);"));
        assert!(header.contains("int32_t printf(const char * arg0, ...);"));
        assert!(header.contains("#endif /* SAQIMA_DEMO_H */"));
    }
}
