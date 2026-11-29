//! `saqdoc` — public-interface documentation generator.
//!
//! The generator reads the same AST and lexer as the compiler, attaches `///`
//! documentation comments to public items/members, and emits a stable JSON
//! model or a self-contained HTML page. Comments and formatting never affect
//! the compiler interface hash; docs have their own content hash.

use saqima_ast::{
    EnumDef, FnDef, GenericParam, Ident, ImplBlock, Item, Module, Path as AstPath, StructDef,
    TraitDef, Type, Visibility,
};
use saqima_common::{hash_canonical_json, ContentHash, Span};
use saqima_interface::{format_fn_signature, format_type, ModuleInterface};
use saqima_lexer::{lex, TokenKind};
use saqima_parser::parse_module;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DOC_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum DocError {
    #[error("parse error: {0}")]
    Parse(String),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocMember {
    pub kind: String,
    pub name: String,
    pub signature: String,
    pub public: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocItem {
    pub kind: String,
    pub name: String,
    pub signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<DocMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocModule {
    pub format_version: u32,
    pub module: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_docs: Option<String>,
    pub interface_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    pub items: Vec<DocItem>,
}

impl DocModule {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Content identity of the documentation (public interface + docs).
    pub fn content_hash(&self) -> ContentHash {
        ContentHash::new(hash_canonical_json(self).expect("documentation model must serialize"))
    }

    pub fn to_html(&self) -> String {
        render_html(self)
    }
}

#[derive(Debug, Clone)]
struct DocComment {
    span: Span,
    text: String,
    inner: bool,
}

pub fn generate(source: &str) -> Result<DocModule, DocError> {
    let parsed = parse_module(source);
    if let Some(error) = parsed.errors.first() {
        return Err(DocError::Parse(format!(
            "{} at {}",
            error.message, error.span
        )));
    }
    let module = parsed
        .module
        .ok_or_else(|| DocError::Parse("parser produced no module".to_string()))?;
    let comments = doc_comments(source)?;
    let module_docs = module_docs(&module, source, &comments);
    let interface_hash = ModuleInterface::from_ast(&module)
        .interface_content_hash()
        .to_hex();
    let imports = module
        .imports
        .iter()
        .map(|import| format!("import {};", import.path.as_dotted_string()))
        .collect();
    let mut items = Vec::new();
    for item in &module.items {
        match item {
            Item::Struct(definition) if definition.vis == Visibility::Public => {
                items.push(struct_item(definition, source, &comments));
            }
            Item::Enum(definition) if definition.vis == Visibility::Public => {
                items.push(enum_item(definition, source, &comments));
            }
            Item::Fn(function) if function.vis == Visibility::Public => {
                items.push(function_item(function, source, &comments));
            }
            Item::Trait(definition) if definition.vis == Visibility::Public => {
                items.push(trait_item(definition, source, &comments));
            }
            Item::Effect(definition) if definition.vis == Visibility::Public => {
                items.push(DocItem {
                    kind: "effect".to_string(),
                    name: definition.name.name.clone(),
                    signature: format!("effect {}", definition.name.name),
                    docs: doc_before(source, &comments, definition.span.start),
                    members: definition
                        .methods
                        .iter()
                        .map(|method| DocMember {
                            kind: "operation".to_string(),
                            name: method.name.name.clone(),
                            signature: format_fn_signature(method),
                            public: true,
                            docs: doc_before(source, &comments, method.span.start),
                        })
                        .collect(),
                });
            }
            Item::Impl(block) => {
                let public_methods: Vec<_> = block
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        Item::Fn(function) if function.vis == Visibility::Public => Some(function),
                        _ => None,
                    })
                    .collect();
                if block.trait_path.is_some() || !public_methods.is_empty() {
                    items.push(impl_item(block, &public_methods, source, &comments));
                }
            }
            Item::Const(definition) if definition.vis == Visibility::Public => {
                items.push(DocItem {
                    kind: "const".to_string(),
                    name: definition.name.name.clone(),
                    signature: format!(
                        "const {}: {}",
                        definition.name.name,
                        format_type(&definition.ty)
                    ),
                    docs: doc_before(source, &comments, definition.span.start),
                    members: Vec::new(),
                });
            }
            Item::TypeAlias(definition) if definition.vis == Visibility::Public => {
                items.push(DocItem {
                    kind: "type_alias".to_string(),
                    name: definition.name.name.clone(),
                    signature: format!(
                        "type {} = {}",
                        definition.name.name,
                        format_type(&definition.ty)
                    ),
                    docs: doc_before(source, &comments, definition.span.start),
                    members: Vec::new(),
                });
            }
            _ => {}
        }
    }
    Ok(DocModule {
        format_version: DOC_FORMAT_VERSION,
        module: module.name.as_dotted_string(),
        module_docs,
        interface_hash,
        imports,
        items,
    })
}

fn struct_item(definition: &StructDef, source: &str, comments: &[DocComment]) -> DocItem {
    let mut members = Vec::new();
    for field in &definition.fields {
        members.push(DocMember {
            kind: "field".to_string(),
            name: field.name.name.clone(),
            signature: format!(
                "{}{}: {}",
                if field.vis == Visibility::Public {
                    "pub "
                } else {
                    ""
                },
                field.name.name,
                format_type(&field.ty)
            ),
            public: field.vis == Visibility::Public,
            docs: doc_before(source, comments, field.span.start),
        });
    }
    for (index, ty) in definition.tuple_fields.iter().enumerate() {
        members.push(DocMember {
            kind: "field".to_string(),
            name: index.to_string(),
            signature: format!("{index}: {}", format_type(ty)),
            public: true,
            docs: None,
        });
    }
    DocItem {
        kind: "struct".to_string(),
        name: definition.name.name.clone(),
        signature: format!(
            "struct {}{}",
            definition.name.name,
            format_generics(&definition.generics)
        ),
        docs: doc_before(source, comments, definition.span.start),
        members,
    }
}

fn enum_item(definition: &EnumDef, source: &str, comments: &[DocComment]) -> DocItem {
    let members = definition
        .variants
        .iter()
        .map(|variant| {
            let suffix = match &variant.fields {
                saqima_ast::VariantFields::Unit => String::new(),
                saqima_ast::VariantFields::Tuple(types) => format!(
                    "({})",
                    types.iter().map(format_type).collect::<Vec<_>>().join(", ")
                ),
                saqima_ast::VariantFields::Struct(fields) => format!(
                    " {{ {} }}",
                    fields
                        .iter()
                        .map(|field| format!(
                            "{}{}: {}",
                            if field.vis == Visibility::Public {
                                "pub "
                            } else {
                                ""
                            },
                            field.name.name,
                            format_type(&field.ty)
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            DocMember {
                kind: "variant".to_string(),
                name: variant.name.name.clone(),
                signature: format!("{}{}", variant.name.name, suffix),
                public: true,
                docs: doc_before(source, comments, variant.span.start),
            }
        })
        .collect();
    DocItem {
        kind: "enum".to_string(),
        name: definition.name.name.clone(),
        signature: format!(
            "enum {}{}",
            definition.name.name,
            format_generics(&definition.generics)
        ),
        docs: doc_before(source, comments, definition.span.start),
        members,
    }
}

fn function_item(function: &FnDef, source: &str, comments: &[DocComment]) -> DocItem {
    DocItem {
        kind: "function".to_string(),
        name: function.name.name.clone(),
        signature: format_fn_signature(function),
        docs: doc_before(source, comments, function.span.start),
        members: Vec::new(),
    }
}

fn trait_item(definition: &TraitDef, source: &str, comments: &[DocComment]) -> DocItem {
    let mut signature = format!(
        "trait {}{}",
        definition.name.name,
        format_generics(&definition.generics)
    );
    if !definition.supertraits.is_empty() {
        signature.push_str(": ");
        signature.push_str(
            &definition
                .supertraits
                .iter()
                .map(path_text)
                .collect::<Vec<_>>()
                .join(" + "),
        );
    }
    let mut members = Vec::new();
    for assoc in &definition.assoc_types {
        members.push(DocMember {
            kind: "associated_type".to_string(),
            name: assoc.name.name.clone(),
            signature: format!(
                "type {}{};",
                assoc.name.name,
                format_generics(&assoc.generics)
            ),
            public: true,
            docs: doc_before(source, comments, assoc.span.start),
        });
    }
    for method in &definition.methods {
        members.push(DocMember {
            kind: "method".to_string(),
            name: method.name.name.clone(),
            signature: format_fn_signature(method),
            public: true,
            docs: doc_before(source, comments, method.span.start),
        });
    }
    DocItem {
        kind: "trait".to_string(),
        name: definition.name.name.clone(),
        signature,
        docs: doc_before(source, comments, definition.span.start),
        members,
    }
}

fn impl_item(
    block: &ImplBlock,
    methods: &[&FnDef],
    source: &str,
    comments: &[DocComment],
) -> DocItem {
    let mut signature = String::from("impl");
    if !block.generics.is_empty() {
        signature.push_str(&format_generics(&block.generics));
    }
    if let Some(trait_path) = &block.trait_path {
        signature.push(' ');
        signature.push_str(&path_text(trait_path));
        signature.push_str(" for ");
    } else {
        signature.push(' ');
    }
    signature.push_str(&format_type(&block.self_ty));
    DocItem {
        kind: "impl".to_string(),
        name: signature.clone(),
        signature,
        docs: doc_before(source, comments, block.span.start),
        members: methods
            .iter()
            .map(|method| DocMember {
                kind: "method".to_string(),
                name: method.name.name.clone(),
                signature: format_fn_signature(method),
                public: true,
                docs: doc_before(source, comments, method.span.start),
            })
            .collect(),
    }
}

fn path_text(path: &AstPath) -> String {
    let mut value = path.as_string();
    if !path.args.is_empty() {
        value.push('<');
        value.push_str(
            &path
                .args
                .iter()
                .map(format_type)
                .collect::<Vec<_>>()
                .join(", "),
        );
        value.push('>');
    }
    value
}

fn format_generics(generics: &[GenericParam]) -> String {
    if generics.is_empty() {
        return String::new();
    }
    format!(
        "<{}>",
        generics
            .iter()
            .map(|param| {
                if param.bounds.is_empty() {
                    param.name.name.clone()
                } else {
                    format!(
                        "{}: {}",
                        param.name.name,
                        param
                            .bounds
                            .iter()
                            .map(path_text)
                            .collect::<Vec<_>>()
                            .join(" + ")
                    )
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn doc_comments(source: &str) -> Result<Vec<DocComment>, DocError> {
    let lexed = lex(source);
    if let Some(error) = lexed.errors.first() {
        return Err(DocError::Parse(format!(
            "{} at {}",
            error.message, error.span
        )));
    }
    Ok(lexed
        .tokens
        .into_iter()
        .filter_map(|token| {
            let TokenKind::DocComment(text) = token.kind else {
                return None;
            };
            let inner = source[token.span.start..].starts_with("//!");
            Some(DocComment {
                span: token.span,
                text,
                inner,
            })
        })
        .collect())
}

fn module_docs(module: &Module, source: &str, comments: &[DocComment]) -> Option<String> {
    let mut docs: Vec<String> = comments
        .iter()
        .filter(|comment| comment.inner)
        .map(|comment| comment.text.clone())
        .collect();
    if docs.is_empty() {
        if let Some(doc) = doc_before(source, comments, module.span.start) {
            docs.push(doc);
        }
    }
    if docs.is_empty() {
        None
    } else {
        Some(docs.join("\n"))
    }
}

fn doc_before(source: &str, comments: &[DocComment], start: usize) -> Option<String> {
    let mut cursor = source[..start.min(source.len())]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let mut docs = Vec::new();
    while cursor > 0 {
        let previous_end = cursor - 1;
        let previous_start = source[..previous_end]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let line = &source[previous_start..previous_end];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("#[") {
            cursor = previous_start;
            continue;
        }
        let comment = comments.iter().find(|comment| {
            !comment.inner
                && comment.span.start >= previous_start
                && comment.span.end <= previous_end
        });
        let Some(comment) = comment else {
            break;
        };
        if !line.trim_start().starts_with("///") {
            break;
        }
        docs.push(comment.text.clone());
        cursor = previous_start;
    }
    docs.reverse();
    if docs.is_empty() {
        None
    } else {
        Some(docs.join("\n"))
    }
}

fn render_html(module: &DocModule) -> String {
    let mut html = String::new();
    html.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    html.push_str(&format!(
        "<title>{} — Saqima docs</title>\n",
        escape_html(&module.module)
    ));
    html.push_str("<style>body{font-family:system-ui,sans-serif;max-width:60rem;margin:2rem auto;padding:0 1rem;line-height:1.45}code,pre{background:#f4f4f4;padding:.15rem .3rem;border-radius:3px}pre{padding:.7rem;overflow:auto}.docs{white-space:pre-wrap;color:#333}.member{margin:.7rem 0}.member h4{margin:.2rem 0}.kind{color:#777;font-size:.85em}</style>\n");
    html.push_str("</head>\n<body>\n");
    html.push_str(&format!(
        "<h1>module {}</h1>\n",
        escape_html(&module.module)
    ));
    if let Some(docs) = &module.module_docs {
        html.push_str(&format!(
            "<pre class=\"docs\">{}</pre>\n",
            escape_html(docs)
        ));
    }
    html.push_str(&format!(
        "<p class=\"kind\">interface {}</p>\n",
        escape_html(&module.interface_hash)
    ));
    if !module.imports.is_empty() {
        html.push_str("<h2>Imports</h2>\n<ul>\n");
        for import in &module.imports {
            html.push_str(&format!("<li><code>{}</code></li>\n", escape_html(import)));
        }
        html.push_str("</ul>\n");
    }
    for (index, item) in module.items.iter().enumerate() {
        let anchor = format!("item-{index}");
        html.push_str(&format!(
            "<section id=\"{anchor}\">\n<h2>{} <span class=\"kind\">{}</span></h2>\n",
            escape_html(&item.name),
            escape_html(&item.kind)
        ));
        html.push_str(&format!(
            "<pre><code>{}</code></pre>\n",
            escape_html(&item.signature)
        ));
        if let Some(docs) = &item.docs {
            html.push_str(&format!(
                "<pre class=\"docs\">{}</pre>\n",
                escape_html(docs)
            ));
        }
        for member in &item.members {
            html.push_str("<div class=\"member\">\n");
            html.push_str(&format!(
                "<h4>{} <span class=\"kind\">{}</span></h4>\n",
                escape_html(&member.name),
                escape_html(&member.kind)
            ));
            html.push_str(&format!(
                "<pre><code>{}</code></pre>\n",
                escape_html(&member.signature)
            ));
            if let Some(docs) = &member.docs {
                html.push_str(&format!(
                    "<pre class=\"docs\">{}</pre>\n",
                    escape_html(docs)
                ));
            }
            html.push_str("</div>\n");
        }
        html.push_str("</section>\n");
    }
    html.push_str("</body>\n</html>\n");
    html
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[allow(dead_code)]
fn ident_name(ident: &Ident) -> &str {
    &ident.name
}

#[allow(dead_code)]
fn type_name(ty: &Type) -> String {
    format_type(ty)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
        //! Demo module docs.

        module demo.docs;

        import std.io;

        /// A point.
        pub struct Point {
            /// The x coordinate.
            pub x: i32,
            y: i32,
        }

        /// A result.
        pub enum ResultCode {
            /// Success.
            Ok,
            Err(i32),
        }

        /// A container.
        pub trait Container {
            /// The item type.
            type Item;
            /// Read the item.
            fn get(&self) -> Self::Item;
        }

        /// Network operations.
        pub effect Network {
            /// Fetch a value.
            fn get(url: String) -> i32;
        }

        /// Add two values.
        pub fn add(a: i32, b: i32) -> i32 { a + b }

        fn private_fn() {}
    "#;

    #[test]
    fn extracts_module_and_item_docs() {
        let docs = generate(SOURCE).unwrap();
        assert_eq!(docs.module, "demo.docs");
        assert_eq!(docs.module_docs.as_deref(), Some("Demo module docs."));
        assert_eq!(docs.items.len(), 5);
        let point = docs.items.iter().find(|item| item.name == "Point").unwrap();
        assert_eq!(point.docs.as_deref(), Some("A point."));
        assert_eq!(point.members[0].docs.as_deref(), Some("The x coordinate."));
        assert_eq!(point.members[1].docs, None);
    }

    #[test]
    fn excludes_private_items() {
        let docs = generate(SOURCE).unwrap();
        assert!(!docs.items.iter().any(|item| item.name == "private_fn"));
    }

    #[test]
    fn emits_json_and_html() {
        let docs = generate(SOURCE).unwrap();
        let json = docs.to_json_pretty().unwrap();
        assert!(json.contains("\"module\": \"demo.docs\""));
        assert!(json.contains("A point."));
        let html = docs.to_html();
        assert!(html.contains("<html"));
        assert!(html.contains("module demo.docs"));
        assert!(html.contains("A point."));
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn escapes_html_in_docs() {
        let source = r#"
            module demo;
            /// Uses <T> & things.
            pub fn f() {}
        "#;
        let docs = generate(source).unwrap();
        let html = docs.to_html();
        assert!(html.contains("Uses &lt;T&gt; &amp; things."));
    }

    #[test]
    fn parses_public_members_and_signatures() {
        let docs = generate(SOURCE).unwrap();
        let container = docs
            .items
            .iter()
            .find(|item| item.name == "Container")
            .unwrap();
        assert_eq!(container.members.len(), 2);
        assert!(container.members[0].signature.contains("type Item;"));
        assert!(container.members[1].signature.contains("fn get"));
        let effect = docs
            .items
            .iter()
            .find(|item| item.name == "Network")
            .unwrap();
        assert_eq!(effect.members[0].name, "get");
    }

    #[test]
    fn content_hash_changes_when_docs_change() {
        let first = generate(SOURCE).unwrap();
        let second = generate(&SOURCE.replace("A point.", "A point with docs.")).unwrap();
        assert_ne!(first.content_hash(), second.content_hash());
        assert_eq!(first.content_hash(), first.content_hash());
    }

    #[test]
    fn rejects_invalid_source() {
        assert!(matches!(
            generate("module demo; pub fn f( {"),
            Err(DocError::Parse(_))
        ));
    }
}
