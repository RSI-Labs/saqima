//! Saqima syntax tree.
//!
//! This is a lossless-enough concrete syntax tree for the first compiler
//! milestone. It deliberately keeps byte spans on every meaningful node so
//! diagnostics, formatting and the language server can share the same parser.

use saqima_common::Span;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

impl Ident {
    pub fn new(name: impl Into<String>, span: Span) -> Self {
        Self {
            name: name.into(),
            span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Path {
    pub segments: Vec<Ident>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Type>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifetime_args: Vec<String>,
    pub span: Span,
}

fn contract_is_empty(contract: &Contract) -> bool {
    contract.requires.is_empty() && contract.ensures.is_empty()
}

impl Path {
    pub fn as_string(&self) -> String {
        self.segments
            .iter()
            .map(|segment| segment.name.as_str())
            .collect::<Vec<_>>()
            .join("::")
    }

    pub fn as_dotted_string(&self) -> String {
        self.segments
            .iter()
            .map(|segment| segment.name.as_str())
            .collect::<Vec<_>>()
            .join(".")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Private,
    Public,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribute {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Module {
    pub name: Path,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<Import>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Import {
    pub path: Path,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Ident>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<Ident>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Item {
    Struct(StructDef),
    Enum(EnumDef),
    Fn(FnDef),
    Trait(TraitDef),
    Effect(EffectDef),
    Impl(ImplBlock),
    Const(ConstDef),
    TypeAlias(TypeAlias),
}

impl Item {
    pub fn span(&self) -> Span {
        match self {
            Item::Struct(item) => item.span,
            Item::Enum(item) => item.span,
            Item::Fn(item) => item.span,
            Item::Trait(item) => item.span,
            Item::Effect(item) => item.span,
            Item::Impl(item) => item.span,
            Item::Const(item) => item.span,
            Item::TypeAlias(item) => item.span,
        }
    }

    /// Extend an item span backwards to include attributes and visibility.
    /// Parser helpers start at the item keyword; callers that consumed `pub`,
    /// `async`, `unsafe` or `#[...]` use this to keep the span covering the
    /// whole declaration.
    pub fn set_span_start(&mut self, start: usize) {
        let span = match self {
            Item::Struct(item) => &mut item.span,
            Item::Enum(item) => &mut item.span,
            Item::Fn(item) => &mut item.span,
            Item::Trait(item) => &mut item.span,
            Item::Effect(item) => &mut item.span,
            Item::Impl(item) => &mut item.span,
            Item::Const(item) => &mut item.span,
            Item::TypeAlias(item) => &mut item.span,
        };
        span.start = start;
    }

    pub fn name(&self) -> Option<&Ident> {
        match self {
            Item::Struct(item) => Some(&item.name),
            Item::Enum(item) => Some(&item.name),
            Item::Fn(item) => Some(&item.name),
            Item::Trait(item) => Some(&item.name),
            Item::Effect(item) => Some(&item.name),
            Item::Const(item) => Some(&item.name),
            Item::TypeAlias(item) => Some(&item.name),
            Item::Impl(_) => None,
        }
    }

    pub fn visibility(&self) -> Visibility {
        match self {
            Item::Struct(item) => item.vis,
            Item::Enum(item) => item.vis,
            Item::Fn(item) => item.vis,
            Item::Trait(item) => item.vis,
            Item::Effect(item) => item.vis,
            Item::Impl(_) => Visibility::Private,
            Item::Const(item) => item.vis,
            Item::TypeAlias(item) => item.vis,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructDef {
    pub name: Ident,
    pub vis: Visibility,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<GenericParam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tuple_fields: Vec<Type>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<Block>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: Ident,
    pub ty: Type,
    pub vis: Visibility,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumDef {
    pub name: Ident,
    pub vis: Visibility,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<GenericParam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<EnumVariant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumVariant {
    pub name: Ident,
    pub fields: VariantFields,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VariantFields {
    Unit,
    Tuple(Vec<Type>),
    Struct(Vec<FieldDef>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Contract {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Expr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ensures: Vec<Expr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FnDef {
    pub name: Ident,
    pub vis: Visibility,
    pub is_async: bool,
    /// Explicit foreign ABI, for example `"C"` from `extern "C"` or
    /// `#[ffi(C)]`. `None` is the internal Saqima ABI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi: Option<String>,
    #[serde(default)]
    pub is_unsafe: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<GenericParam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub variadic: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ret: Option<Type>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Path>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub where_clause: Vec<WherePredicate>,
    #[serde(default, skip_serializing_if = "contract_is_empty")]
    pub contract: Contract,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Block>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub name: Ident,
    pub ty: Type,
    pub is_self: bool,
    #[serde(default)]
    pub is_mut: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DynBound {
    pub path: Path,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<AssocBinding>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssocBinding {
    pub name: Ident,
    /// Generic arguments for a GAT binding (`dyn Factory<Output<i32> = i32>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Type>,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenericParam {
    pub name: Ident,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bounds: Vec<Path>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifetime_bounds: Vec<String>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WherePredicate {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub for_lifetimes: Vec<String>,
    pub ty: Type,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bounds: Vec<Path>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraitDef {
    pub name: Ident,
    pub vis: Visibility,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<GenericParam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supertraits: Vec<Path>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assoc_types: Vec<AssocTypeDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<FnDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssocTypeDecl {
    pub name: Ident,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<GenericParam>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectDef {
    pub name: Ident,
    pub vis: Visibility,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<FnDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImplBlock {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<GenericParam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trait_path: Option<Path>,
    pub self_ty: Type,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConstDef {
    pub name: Ident,
    pub vis: Visibility,
    pub ty: Type,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeAlias {
    pub name: Ident,
    pub vis: Visibility,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generics: Vec<GenericParam>,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Type {
    Path(Path),
    Ref {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lifetime: Option<String>,
        mutable: bool,
        inner: Box<Type>,
        span: Span,
    },
    Pointer {
        mutable: bool,
        inner: Box<Type>,
        span: Span,
    },
    Tuple(Vec<Type>, Span),
    Unit(Span),
    Array {
        element: Box<Type>,
        len: Option<Box<Expr>>,
        span: Span,
    },
    Slice(Box<Type>, Span),
    Fn {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        for_lifetimes: Vec<String>,
        params: Vec<Type>,
        ret: Option<Box<Type>>,
        span: Span,
    },
    Dyn {
        bounds: Vec<DynBound>,
        span: Span,
    },
    Never(Span),
    Infer(Span),
}

impl Type {
    pub fn span(&self) -> Span {
        match self {
            Type::Path(path) => path.span,
            Type::Ref { span, .. }
            | Type::Pointer { span, .. }
            | Type::Tuple(_, span)
            | Type::Unit(span)
            | Type::Array { span, .. }
            | Type::Slice(_, span)
            | Type::Fn { span, .. }
            | Type::Dyn { span, .. }
            | Type::Never(span)
            | Type::Infer(span) => *span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Stmt {
    Let(LetStmt),
    Expr { expr: Expr, semicolon: bool },
    Return(Option<Expr>, Span),
    Break(Span),
    Continue(Span),
    Item(Item),
}

impl Stmt {
    pub fn span(&self) -> Span {
        match self {
            Stmt::Let(stmt) => stmt.span,
            Stmt::Expr { expr, .. } => expr.span(),
            Stmt::Return(_, span) | Stmt::Break(span) | Stmt::Continue(span) => *span,
            Stmt::Item(item) => item.span(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LetStmt {
    pub mutable: bool,
    pub name: Ident,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ty: Option<Type>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub init: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosureParam {
    pub name: Ident,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<Type>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    Literal(Literal),
    Path(Path),
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        span: Span,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
        span: Span,
    },
    Assign {
        target: Box<Expr>,
        value: Box<Expr>,
        span: Span,
    },
    Field {
        base: Box<Expr>,
        field: Ident,
        span: Span,
    },
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
        span: Span,
    },
    StructInit {
        path: Path,
        fields: Vec<FieldInit>,
        span: Span,
    },
    If {
        cond: Box<Expr>,
        then_branch: Block,
        else_branch: Option<Box<Expr>>,
        span: Span,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
        span: Span,
    },
    While {
        cond: Box<Expr>,
        body: Block,
        span: Span,
    },
    Loop {
        body: Block,
        span: Span,
    },
    For {
        pattern: Pattern,
        iter: Box<Expr>,
        body: Block,
        span: Span,
    },
    Handle {
        effect: Path,
        handler: Box<Expr>,
        body: Block,
        span: Span,
    },
    Catch {
        body: Block,
        param: Ident,
        handler: Block,
        span: Span,
    },
    Block(Block),
    UnsafeBlock {
        block: Block,
        span: Span,
    },
    AsyncBlock {
        block: Block,
        span: Span,
    },
    Scope {
        block: Block,
        span: Span,
    },
    Process {
        block: Block,
        span: Span,
    },
    Closure {
        params: Vec<ClosureParam>,
        ret: Option<Type>,
        body: Box<Expr>,
        span: Span,
    },
    Await {
        expr: Box<Expr>,
        span: Span,
    },
    Try {
        expr: Box<Expr>,
        span: Span,
    },
    Cast {
        expr: Box<Expr>,
        ty: Type,
        span: Span,
    },
    Return(Option<Box<Expr>>, Span),
    Break(Option<Box<Expr>>, Span),
    Continue(Span),
    Tuple(Vec<Expr>, Span),
    Array {
        items: Vec<Expr>,
        span: Span,
    },
    Paren(Box<Expr>, Span),
    Range {
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        inclusive: bool,
        span: Span,
    },
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Literal(literal) => literal.span,
            Expr::Path(path) => path.span,
            Expr::Call { span, .. }
            | Expr::Binary { span, .. }
            | Expr::Unary { span, .. }
            | Expr::Assign { span, .. }
            | Expr::Field { span, .. }
            | Expr::Index { span, .. }
            | Expr::StructInit { span, .. }
            | Expr::If { span, .. }
            | Expr::Match { span, .. }
            | Expr::While { span, .. }
            | Expr::Loop { span, .. }
            | Expr::For { span, .. }
            | Expr::Handle { span, .. }
            | Expr::Catch { span, .. }
            | Expr::AsyncBlock { span, .. }
            | Expr::Scope { span, .. }
            | Expr::Process { span, .. }
            | Expr::Closure { span, .. }
            | Expr::UnsafeBlock { span, .. }
            | Expr::Await { span, .. }
            | Expr::Try { span, .. }
            | Expr::Cast { span, .. }
            | Expr::Continue(span)
            | Expr::Tuple(_, span)
            | Expr::Array { span, .. }
            | Expr::Paren(_, span)
            | Expr::Range { span, .. } => *span,
            Expr::Block(block) => block.span,
            Expr::Return(_, span) | Expr::Break(_, span) => *span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldInit {
    pub name: Ident,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchArm {
    pub pattern: Pattern,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Pattern {
    Wildcard(Span),
    Literal(Literal),
    Path(Path),
    Binding {
        mutable: bool,
        name: Ident,
        subpattern: Option<Box<Pattern>>,
        span: Span,
    },
    Tuple(Vec<Pattern>, Span),
    TupleStruct {
        path: Path,
        elems: Vec<Pattern>,
        span: Span,
    },
    Struct {
        path: Path,
        fields: Vec<(Ident, Pattern)>,
        rest: bool,
        span: Span,
    },
    Or(Vec<Pattern>, Span),
}

impl Pattern {
    pub fn span(&self) -> Span {
        match self {
            Pattern::Wildcard(span)
            | Pattern::Tuple(_, span)
            | Pattern::TupleStruct { span, .. }
            | Pattern::Struct { span, .. }
            | Pattern::Or(_, span)
            | Pattern::Binding { span, .. } => *span,
            Pattern::Literal(literal) => literal.span,
            Pattern::Path(path) => path.span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Literal {
    pub kind: LiteralKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LiteralKind {
    Int(String),
    Float(String),
    String(String),
    Char(char),
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn precedence(self) -> u8 {
        match self {
            BinOp::Or => 1,
            BinOp::And => 2,
            BinOp::BitOr => 3,
            BinOp::BitXor => 4,
            BinOp::BitAnd => 5,
            BinOp::Eq | BinOp::Ne => 6,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 7,
            BinOp::Shl | BinOp::Shr => 8,
            BinOp::Add | BinOp::Sub => 9,
            BinOp::Mul | BinOp::Div | BinOp::Rem => 10,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnOp {
    Neg,
    Not,
    Deref,
    Ref,
    RefMut,
}

impl UnOp {
    pub fn as_str(self) -> &'static str {
        match self {
            UnOp::Neg => "-",
            UnOp::Not => "!",
            UnOp::Deref => "*",
            UnOp::Ref => "&",
            UnOp::RefMut => "&mut",
        }
    }
}
