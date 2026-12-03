//! Deterministic binary `.smi` encoding.
//!
//! The format is a small length-prefixed encoding of the same model as the JSON
//! artifact. It is versioned by `schema_version` and is independent of JSON
//! formatting. Strings and collections are bounded while decoding.

use saqima_common::ContentHash;

use crate::{
    InterfaceArtifact, InterfaceDependency, InterfaceEnumVariant, InterfaceField, InterfaceItem,
    InterfaceParam, LayoutMode, ModuleInterface,
};

pub const BINARY_MAGIC: &[u8; 4] = b"SMI1";
const MAX_STRING: usize = 1 << 20;
const MAX_COLLECTION: usize = 1 << 20;

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn str(&mut self, value: &str) {
        self.u32(value.len() as u32);
        self.bytes.extend_from_slice(value.as_bytes());
    }

    fn hash(&mut self, value: ContentHash) {
        self.bytes.extend_from_slice(value.as_bytes());
    }

    fn opt_str(&mut self, value: Option<&str>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.str(value);
            }
            None => self.u8(0),
        }
    }

    fn opt_hash(&mut self, value: Option<ContentHash>) {
        match value {
            Some(value) => {
                self.u8(1);
                self.hash(value);
            }
            None => self.u8(0),
        }
    }

    fn strings(&mut self, values: &[String]) {
        self.u32(values.len() as u32);
        for value in values {
            self.str(value);
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

type Result<T> = std::result::Result<T, String>;

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| "binary .smi length overflow".to_string())?;
        if end > self.bytes.len() {
            return Err("binary .smi is truncated".to_string());
        }
        let value = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(value)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn len(&mut self) -> Result<usize> {
        let value = self.u32()? as usize;
        if value > MAX_COLLECTION {
            return Err(format!("binary .smi collection too large: {value}"));
        }
        Ok(value)
    }

    fn str(&mut self) -> Result<String> {
        let len = self.u32()? as usize;
        if len > MAX_STRING {
            return Err(format!("binary .smi string too large: {len}"));
        }
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|error| format!("binary .smi string is not UTF-8: {error}"))
    }

    fn hash(&mut self) -> Result<ContentHash> {
        let bytes = self.take(32)?;
        let mut hash = [0u8; 32];
        hash.copy_from_slice(bytes);
        Ok(ContentHash::new(hash))
    }

    fn opt_str(&mut self) -> Result<Option<String>> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.str()?)),
            _ => Err("invalid optional string tag".to_string()),
        }
    }

    fn opt_hash(&mut self) -> Result<Option<ContentHash>> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.hash()?)),
            _ => Err("invalid optional hash tag".to_string()),
        }
    }

    fn strings(&mut self) -> Result<Vec<String>> {
        let count = self.len()?;
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            values.push(self.str()?);
        }
        Ok(values)
    }
}

fn write_item(writer: &mut Writer, item: &InterfaceItem, format_minor: u32) {
    match item {
        InterfaceItem::Struct {
            name,
            layout,
            generics,
            fields,
        } => {
            writer.u8(0);
            writer.str(name);
            writer.u8(match layout {
                LayoutMode::Opaque => 0,
                LayoutMode::Frozen => 1,
                LayoutMode::Packed => 2,
                LayoutMode::C => 3,
            });
            writer.strings(generics);
            writer.u32(fields.len() as u32);
            for field in fields {
                writer.str(&field.name);
                writer.str(&field.ty);
                writer.u8(u8::from(field.public));
            }
        }
        InterfaceItem::Enum {
            name,
            generics,
            variants,
        } => {
            writer.u8(1);
            writer.str(name);
            writer.strings(generics);
            writer.u32(variants.len() as u32);
            for variant in variants {
                writer.str(&variant.name);
                writer.strings(&variant.fields);
            }
        }
        InterfaceItem::Function {
            name,
            signature,
            is_async,
            generics,
            params,
            ret,
            effects,
        } => {
            writer.u8(2);
            writer.str(name);
            writer.str(signature);
            writer.u8(u8::from(*is_async));
            writer.strings(generics);
            writer.u32(params.len() as u32);
            for param in params {
                writer.str(&param.name);
                writer.str(&param.ty);
                writer.u8(u8::from(param.is_self));
            }
            writer.opt_str(ret.as_deref());
            writer.strings(effects);
        }
        InterfaceItem::Trait {
            name,
            generics,
            supertraits,
            assoc_types,
            methods,
        } => {
            writer.u8(3);
            writer.str(name);
            writer.strings(generics);
            writer.strings(supertraits);
            writer.strings(assoc_types);
            writer.strings(methods);
        }
        InterfaceItem::Effect { name, methods } => {
            writer.u8(4);
            writer.str(name);
            writer.strings(methods);
        }
        InterfaceItem::Impl {
            trait_path,
            self_ty,
            methods,
            assoc_types,
        } => {
            writer.u8(5);
            writer.opt_str(trait_path.as_deref());
            writer.str(self_ty);
            writer.strings(methods);
            if format_minor >= 1 {
                writer.strings(assoc_types);
            }
        }
        InterfaceItem::Const { name, ty, value } => {
            writer.u8(6);
            writer.str(name);
            writer.str(ty);
            if format_minor >= 2 {
                writer.opt_str(value.as_deref());
            }
        }
        InterfaceItem::TypeAlias { name, ty } => {
            writer.u8(7);
            writer.str(name);
            writer.str(ty);
        }
    }
}

fn read_item(reader: &mut Reader<'_>, format_minor: u32) -> Result<InterfaceItem> {
    Ok(match reader.u8()? {
        0 => {
            let name = reader.str()?;
            let layout = match reader.u8()? {
                0 => LayoutMode::Opaque,
                1 => LayoutMode::Frozen,
                2 => LayoutMode::Packed,
                3 => LayoutMode::C,
                _ => return Err("invalid struct layout tag".to_string()),
            };
            let generics = reader.strings()?;
            let count = reader.len()?;
            let mut fields = Vec::with_capacity(count);
            for _ in 0..count {
                fields.push(InterfaceField {
                    name: reader.str()?,
                    ty: reader.str()?,
                    public: reader.u8()? != 0,
                });
            }
            InterfaceItem::Struct {
                name,
                layout,
                generics,
                fields,
            }
        }
        1 => {
            let name = reader.str()?;
            let generics = reader.strings()?;
            let count = reader.len()?;
            let mut variants = Vec::with_capacity(count);
            for _ in 0..count {
                variants.push(InterfaceEnumVariant {
                    name: reader.str()?,
                    fields: reader.strings()?,
                });
            }
            InterfaceItem::Enum {
                name,
                generics,
                variants,
            }
        }
        2 => {
            let name = reader.str()?;
            let signature = reader.str()?;
            let is_async = reader.u8()? != 0;
            let generics = reader.strings()?;
            let count = reader.len()?;
            let mut params = Vec::with_capacity(count);
            for _ in 0..count {
                params.push(InterfaceParam {
                    name: reader.str()?,
                    ty: reader.str()?,
                    is_self: reader.u8()? != 0,
                });
            }
            let ret = reader.opt_str()?;
            let effects = reader.strings()?;
            InterfaceItem::Function {
                name,
                signature,
                is_async,
                generics,
                params,
                ret,
                effects,
            }
        }
        3 => InterfaceItem::Trait {
            name: reader.str()?,
            generics: reader.strings()?,
            supertraits: reader.strings()?,
            assoc_types: reader.strings()?,
            methods: reader.strings()?,
        },
        4 => InterfaceItem::Effect {
            name: reader.str()?,
            methods: reader.strings()?,
        },
        5 => InterfaceItem::Impl {
            trait_path: reader.opt_str()?,
            self_ty: reader.str()?,
            methods: reader.strings()?,
            assoc_types: if format_minor >= 1 {
                reader.strings()?
            } else {
                Vec::new()
            },
        },
        6 => InterfaceItem::Const {
            name: reader.str()?,
            ty: reader.str()?,
            value: if format_minor >= 2 {
                reader.opt_str()?
            } else {
                None
            },
        },
        7 => InterfaceItem::TypeAlias {
            name: reader.str()?,
            ty: reader.str()?,
        },
        other => return Err(format!("invalid interface item tag {other}")),
    })
}

/// Encode the artifact body (everything except the signature block). This is
/// also the exact payload covered by an interface signature.
pub(crate) fn encode_body(artifact: &InterfaceArtifact) -> std::result::Result<Vec<u8>, String> {
    let mut writer = Writer::default();
    writer.bytes.extend_from_slice(BINARY_MAGIC);
    writer.u32(artifact.schema_version);
    writer.u32(artifact.format_version);
    writer.u32(artifact.format_minor);
    writer.u32(artifact.module_abi_version);
    writer.u32(artifact.module_abi_minor);
    writer.str(&artifact.language_edition);
    writer.str(&artifact.producer_version);
    writer.strings(&artifact.runtime_abi_requirements);
    writer.hash(artifact.interface_hash);

    let interface = &artifact.interface;
    writer.u32(interface.format_version);
    writer.str(&interface.module);
    writer.str(&interface.language_edition);
    writer.u32(interface.module_abi_version);
    writer.strings(&interface.runtime_abi_requirements);
    writer.u32(interface.dependencies.len() as u32);
    for dependency in &interface.dependencies {
        writer.str(&dependency.path);
        writer.opt_hash(dependency.interface_hash);
    }
    writer.strings(&interface.imports);
    writer.u32(interface.items.len() as u32);
    for item in &interface.items {
        write_item(&mut writer, item, artifact.format_minor);
    }
    Ok(writer.bytes)
}

/// Decode an artifact body and return it plus the offset where the signature
/// block starts.
pub(crate) fn decode_body(bytes: &[u8]) -> std::result::Result<(InterfaceArtifact, usize), String> {
    let mut reader = Reader::new(bytes);
    if reader.take(4)? != BINARY_MAGIC {
        return Err("invalid binary .smi magic".to_string());
    }
    let schema_version = reader.u32()?;
    let format_version = reader.u32()?;
    let format_minor = reader.u32()?;
    let module_abi_version = reader.u32()?;
    let module_abi_minor = reader.u32()?;
    let language_edition = reader.str()?;
    let producer_version = reader.str()?;
    let runtime_abi_requirements = reader.strings()?;
    let interface_hash = reader.hash()?;
    let interface_format_version = reader.u32()?;
    let module = reader.str()?;
    let interface_edition = reader.str()?;
    let interface_abi = reader.u32()?;
    let interface_requirements = reader.strings()?;
    let dependency_count = reader.len()?;
    let mut dependencies = Vec::with_capacity(dependency_count);
    for _ in 0..dependency_count {
        dependencies.push(InterfaceDependency {
            path: reader.str()?,
            interface_hash: reader.opt_hash()?,
        });
    }
    let imports = reader.strings()?;
    let item_count = reader.len()?;
    let mut items = Vec::with_capacity(item_count);
    for _ in 0..item_count {
        items.push(read_item(&mut reader, format_minor)?);
    }
    let interface = ModuleInterface {
        format_version: interface_format_version,
        module,
        language_edition: interface_edition,
        module_abi_version: interface_abi,
        runtime_abi_requirements: interface_requirements,
        dependencies,
        imports,
        items,
    };
    Ok((
        InterfaceArtifact {
            schema_version,
            format_version,
            format_minor,
            module_abi_version,
            module_abi_minor,
            language_edition,
            producer_version,
            runtime_abi_requirements,
            interface_hash,
            interface,
            signature: None,
        },
        reader.offset,
    ))
}
