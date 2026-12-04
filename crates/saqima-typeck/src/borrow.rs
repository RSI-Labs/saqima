//! NLL-style ownership and borrow checking.
//!
//! The checker lowers each typed function into a small control-flow graph of
//! ownership events (uses, moves, definitions, borrows, assignments, storage
//! deaths and returns). It then runs three dataflow analyses:
//!
//! * backward liveness of reference locals (the NLL "region" of a borrow);
//! * forward maybe-moved state;
//! * forward definitely-alive storage.
//!
//! Loans are live exactly while the reference that holds them is live, not
//! until the end of the enclosing block. This is the key difference from the
//! previous block-scoped checker: a borrow ends at its last use, so later
//! moves, assignments and fresh borrows are accepted when the old loan is
//! dead.
//!
//! The checker also enforces storage lifetimes: a returned reference or a
//! reference stored beyond the lifetime of its referent is rejected, including
//! the "assign a borrow of an inner-block local to an outer reference" case.
//!
//! Known approximations (documented in `docs/19-checker.md`):
//!
//! * explicit lifetime parameters and generic lifetime bounds are not part of
//!   the source language yet; regions are inferred from storage and uses;
//! * reference copies (`let s = r;`) are tracked through alias classes, but
//!   references hidden inside arbitrary aggregates are only tied to the
//!   aggregate's local conservatively;
//! * field paths are tracked for struct fields; array indices are treated as
//!   the whole array.

use std::collections::{BTreeSet, HashMap, HashSet};

use saqima_common::{Diagnostic, Span};

use crate::checker::substitute;
use crate::hir::{
    LocalId, TypedBlock, TypedExpr, TypedExprKind, TypedFunction, TypedPattern, TypedProgram,
    TypedStmt,
};
use crate::Ty;

/// A place rooted at a local, with a struct-field path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Place {
    local: LocalId,
    fields: Vec<usize>,
}

impl Place {
    fn root(local: LocalId) -> Self {
        Self {
            local,
            fields: Vec::new(),
        }
    }

    fn overlaps(&self, other: &Place) -> bool {
        self.local == other.local
            && (self.fields.starts_with(&other.fields) || other.fields.starts_with(&self.fields))
    }

    fn display(&self, function: &TypedFunction) -> String {
        let mut value = function
            .locals
            .get(self.local.0 as usize)
            .map(|local| local.name.clone())
            .unwrap_or_else(|| "<local>".to_string());
        for field in &self.fields {
            value.push_str(&format!(".{field}"));
        }
        value
    }
}

#[derive(Debug, Clone)]
struct Loan {
    place: Place,
    mutable: bool,
    /// The local reference that holds this loan. `None` means a temporary
    /// borrow that is only live inside its statement.
    holder: Option<LocalId>,
    /// Set for reborrows such as `&*r` or `&p.field` where `p` is a reference.
    via: Option<LocalId>,
    creation: usize,
    stmt: usize,
    span: Span,
}

#[derive(Debug, Clone)]
enum NodeKind {
    Nop,
    Use {
        local: LocalId,
    },
    Move {
        local: LocalId,
    },
    Def {
        local: LocalId,
        copy_from: Option<LocalId>,
        initialized: bool,
    },
    StorageDead {
        local: LocalId,
    },
    Assign {
        target: LocalId,
    },
    Return {
        returned: Option<LocalId>,
        direct: Vec<usize>,
    },
    EndStmt,
}

#[derive(Debug, Clone)]
struct Node {
    kind: NodeKind,
    span: Span,
    stmt: usize,
    succs: Vec<usize>,
}

#[derive(Debug, Default)]
struct Cfg {
    nodes: Vec<Node>,
    loans: Vec<Loan>,
    stmt_ends: HashMap<usize, usize>,
}

pub fn check_ownership(program: &TypedProgram) -> Vec<Diagnostic> {
    let mut checker = OwnershipChecker {
        program,
        diagnostics: Vec::new(),
    };
    for function in program.functions.values() {
        checker.check_function(function);
    }
    for function in program.methods.values() {
        checker.check_function(function);
    }
    checker.diagnostics
}

struct OwnershipChecker<'a> {
    program: &'a TypedProgram,
    diagnostics: Vec<Diagnostic>,
}

impl OwnershipChecker<'_> {
    fn check_function(&mut self, function: &TypedFunction) {
        let mut builder = Builder::new(self.program, function);
        let entry = builder.node(NodeKind::Nop, function.span);
        builder.current = Some(entry);
        builder.walk_block(&function.body, true);
        let builder_diagnostics = std::mem::take(&mut builder.diagnostics);
        let cfg = builder.finish();
        let mut analysis = FunctionAnalysis::new(self.program, function, &cfg);
        analysis.run();
        self.diagnostics.extend(builder_diagnostics);
        self.diagnostics.extend(analysis.diagnostics);
    }
}

struct Builder<'a> {
    program: &'a TypedProgram,
    function: &'a TypedFunction,
    cfg: Cfg,
    current: Option<usize>,
    stmt: usize,
    /// Loans created while evaluating the current statement/initializer.
    pending: Vec<usize>,
    /// (break target, continue target)
    loops: Vec<(usize, usize)>,
    /// Locals declared directly in the current block.
    block_locals: Vec<Vec<LocalId>>,
    /// Borrowing aggregates consumed by the current initializer. Their loans
    /// are transferred to the destination local.
    pending_sources: Vec<LocalId>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Builder<'a> {
    fn new(program: &'a TypedProgram, function: &'a TypedFunction) -> Self {
        Self {
            program,
            function,
            cfg: Cfg::default(),
            current: None,
            stmt: 0,
            pending: Vec::new(),
            loops: Vec::new(),
            block_locals: Vec::new(),
            pending_sources: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        if !self.diagnostics.iter().any(|existing| {
            existing.code == diagnostic.code
                && existing.span == diagnostic.span
                && existing.message == diagnostic.message
        }) {
            self.diagnostics.push(diagnostic);
        }
    }

    fn node(&mut self, kind: NodeKind, span: Span) -> usize {
        let id = self.cfg.nodes.len();
        self.cfg.nodes.push(Node {
            kind,
            span,
            stmt: self.stmt,
            succs: Vec::new(),
        });
        id
    }

    fn emit(&mut self, kind: NodeKind, span: Span) -> usize {
        let id = self.node(kind, span);
        self.connect_current(id);
        self.current = Some(id);
        id
    }

    fn connect_current(&mut self, target: usize) {
        if let Some(current) = self.current {
            self.cfg.nodes[current].succs.push(target);
        }
    }

    fn branch_target(&mut self, kind: NodeKind, span: Span, from: usize) -> usize {
        let id = self.node(kind, span);
        self.cfg.nodes[from].succs.push(id);
        id
    }

    fn new_stmt(&mut self) {
        self.stmt += 1;
        self.pending.clear();
        self.pending_sources.clear();
    }

    fn end_stmt(&mut self) {
        if self.current.is_some() {
            let id = self.emit(NodeKind::EndStmt, self.span_of_current());
            self.cfg.stmt_ends.insert(self.stmt, id);
        }
        self.pending.clear();
        self.pending_sources.clear();
    }

    fn span_of_current(&self) -> Span {
        self.current
            .and_then(|id| self.cfg.nodes.get(id).map(|node| node.span))
            .unwrap_or(Span::empty(0))
    }

    fn finish(self) -> Cfg {
        self.cfg
    }

    fn local(&self, id: LocalId) -> Option<&crate::LocalInfo> {
        self.function.locals.get(id.0 as usize)
    }

    fn local_ty(&self, id: LocalId) -> Ty {
        self.local(id)
            .map(|local| local.ty.clone())
            .unwrap_or(Ty::Error)
    }

    fn is_copy(&self, ty: &Ty) -> bool {
        self.program.is_copy(ty)
    }

    fn local_is_ref(&self, id: LocalId) -> bool {
        ty_contains_borrow(self.program, &self.local_ty(id), &mut BTreeSet::new())
    }

    // ------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------

    /// If this place expression goes through a reference (implicit field
    /// access on `&T`, explicit `*r`, or a cast), return that reference local.
    fn reborrow_root(&self, expr: &TypedExpr) -> Option<LocalId> {
        match &expr.kind {
            TypedExprKind::Field { base, .. } | TypedExprKind::Index { base, .. } => {
                if let Some(root) = root_local(base) {
                    if self.local_is_ref(root) {
                        return Some(root);
                    }
                }
                self.reborrow_root(base)
            }
            TypedExprKind::Unary {
                op: saqima_ast::UnOp::Deref,
                expr,
            } => root_local(expr),
            TypedExprKind::Cast { expr } => self.reborrow_root(expr),
            _ => None,
        }
    }

    fn emit_place(&mut self, expr: &TypedExpr) -> Option<Place> {
        match &expr.kind {
            TypedExprKind::Local(id) => Some(Place::root(*id)),
            TypedExprKind::Field { base, index, .. } => {
                let mut place = self.emit_place(base)?;
                place.fields.push(*index);
                Some(place)
            }
            TypedExprKind::Index { base, .. } => {
                // Dynamic index: treat the whole array as borrowed.
                self.emit_place(base)
            }
            TypedExprKind::Unary {
                op: saqima_ast::UnOp::Deref,
                expr,
            } => {
                // `*&place` is the place itself.
                if let TypedExprKind::Unary {
                    op: saqima_ast::UnOp::Ref | saqima_ast::UnOp::RefMut,
                    expr: operand,
                } = &expr.kind
                {
                    return self.emit_place(operand);
                }
                // Borrow through a reference: the loan target is the
                // reference local, with `via` marking it as a reborrow.
                self.emit_value(expr);
                root_local(expr).map(Place::root)
            }
            _ => None,
        }
    }

    /// A read of a Copy field only uses its owner; it does not move it.
    fn emit_read(&mut self, expr: &TypedExpr) {
        match &expr.kind {
            TypedExprKind::Local(id) => {
                self.emit(NodeKind::Use { local: *id }, expr.span);
            }
            TypedExprKind::Field { base, .. } | TypedExprKind::Index { base, .. } => {
                self.emit_read(base)
            }
            _ => self.emit_value(expr),
        }
    }

    fn emit_value(&mut self, expr: &TypedExpr) {
        match &expr.kind {
            TypedExprKind::Local(id) => {
                let ty = self.local_ty(*id);
                if self.local_is_ref(*id) || self.is_copy(&ty) {
                    self.emit(NodeKind::Use { local: *id }, expr.span);
                } else {
                    self.emit(NodeKind::Move { local: *id }, expr.span);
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
            | TypedExprKind::Error => {}
            TypedExprKind::Call { args, .. } => {
                for arg in args {
                    self.emit_value(arg);
                }
            }
            TypedExprKind::Builtin { name, args } => {
                if name == "vec_new" {
                    if let Ty::Generic(type_name, type_args) = &expr.ty {
                        if type_name == "Vec" {
                            if let Some(element) = type_args.first() {
                                if !self.is_copy(element)
                                    && !crate::checker::ty_has_type_param(element)
                                {
                                    self.report(Diagnostic::error(
                                        "SAQ1032",
                                        format!(
                                            "`Vec<{}>` needs Copy elements; use a Vec of Copy values or add explicit ownership glue",
                                            element.display()
                                        ),
                                        expr.span,
                                    ));
                                }
                            }
                        }
                    }
                }
                for arg in args {
                    self.emit_value(arg);
                }
            }
            TypedExprKind::IndirectCall { callee, args } => {
                self.emit_value(callee);
                for arg in args {
                    self.emit_value(arg);
                }
            }
            TypedExprKind::DynamicCall { receiver, args, .. } => {
                self.emit_value(receiver);
                for arg in args {
                    self.emit_value(arg);
                }
            }
            TypedExprKind::DynCoerce { expr, .. } => self.emit_value(expr),
            TypedExprKind::SpawnTask { call, .. }
            | TypedExprKind::CancelTask { task: call }
            | TypedExprKind::Resume { value: call } => self.emit_value(call),
            TypedExprKind::EffectCall { args, .. } => {
                for arg in args {
                    self.emit_value(arg);
                }
            }
            TypedExprKind::Catch {
                body,
                param,
                handler,
                ..
            } => {
                self.walk_block(body, false);
                let checkpoint = self.block_locals.len();
                self.block_locals.push(Vec::new());
                self.new_stmt();
                self.define(*param, None, true, Vec::new(), expr.span);
                if let Some(scope) = self.block_locals.last_mut() {
                    scope.push(*param);
                }
                self.end_stmt();
                self.walk_block(handler, false);
                self.block_locals.truncate(checkpoint);
            }
            TypedExprKind::HandleEffect { handler, body, .. } => {
                self.emit_value(handler);
                self.walk_block(body, false);
            }
            TypedExprKind::Binary { op, lhs, rhs } => {
                if matches!(op, saqima_ast::BinOp::Eq | saqima_ast::BinOp::Ne)
                    && matches!(lhs.ty, Ty::String | Ty::Str)
                {
                    // Equality reads string contents; it does not consume the
                    // operands.  Otherwise `a == b` would silently move two
                    // owned strings.
                    self.emit_read(lhs);
                    self.emit_read(rhs);
                } else {
                    self.emit_value(lhs);
                    self.emit_value(rhs);
                }
            }
            TypedExprKind::Unary { op, expr: inner } => match op {
                saqima_ast::UnOp::Ref | saqima_ast::UnOp::RefMut => {
                    if let Some(place) = self.emit_place(inner) {
                        if let Some(root) = root_local(inner) {
                            self.emit(NodeKind::Use { local: root }, expr.span);
                        }
                        let mutable = matches!(op, saqima_ast::UnOp::RefMut);
                        let node = self.emit(NodeKind::Nop, expr.span);
                        let id = self.cfg.loans.len();
                        self.cfg.loans.push(Loan {
                            place,
                            mutable,
                            holder: None,
                            via: self.reborrow_root(inner),
                            creation: node,
                            stmt: self.stmt,
                            span: expr.span,
                        });
                        self.pending.push(id);
                    }
                }
                _ => self.emit_value(inner),
            },
            TypedExprKind::Assign { target, value } => {
                self.emit_assign(target, value, expr.span);
            }
            TypedExprKind::Field { base, .. } => {
                if self.is_copy(&expr.ty) {
                    self.emit_read(base);
                } else {
                    if matches!(base.ty, Ty::Ref { mutable: false, .. })
                        && !crate::checker::ty_has_type_param(&expr.ty)
                    {
                        self.report(Diagnostic::error(
                            "SAQ1013",
                            format!(
                                "cannot move `{}` out of a borrowed value",
                                expr.ty.display()
                            ),
                            expr.span,
                        ));
                    }
                    self.emit_value(base);
                }
            }
            TypedExprKind::Index { base, index, .. } => {
                if !self.is_copy(&expr.ty) {
                    self.report(Diagnostic::error(
                        "SAQ1013",
                        format!(
                            "cannot copy non-Copy array element `{}`; use a reference or a Copy element type",
                            expr.ty.display()
                        ),
                        expr.span,
                    ));
                }
                self.emit_read(base);
                self.emit_value(index);
            }
            TypedExprKind::Array(items) => {
                for item in items {
                    self.emit_value(item);
                }
            }
            TypedExprKind::StructInit { fields, .. } => {
                for (_, value) in fields {
                    self.emit_value(value);
                }
            }
            TypedExprKind::EnumInit { fields, .. } => {
                for value in fields {
                    self.emit_value(value);
                }
            }
            TypedExprKind::If {
                cond,
                then_block,
                else_branch,
            } => self.emit_if(cond, then_block, else_branch.as_deref()),
            TypedExprKind::Match { scrutinee, arms } => self.emit_match(scrutinee, arms),
            TypedExprKind::Block(block)
            | TypedExprKind::Scope { block }
            | TypedExprKind::Process { block } => {
                self.walk_block(block, false);
            }
            TypedExprKind::Cast { expr } | TypedExprKind::Await { expr } => {
                self.emit_value(expr);
            }
            TypedExprKind::Try { expr, .. } => self.emit_value(expr),
            TypedExprKind::Return(value) => self.emit_return(value.as_deref(), expr.span),
            TypedExprKind::Break => self.emit_jump(true, expr.span),
            TypedExprKind::Continue => self.emit_jump(false, expr.span),
        }
    }

    fn emit_assign(&mut self, target: &TypedExpr, value: &TypedExpr, span: Span) {
        // Assignment through a dereference writes the pointee: it is a use of
        // the reference and cannot be resolved to a local place.
        if let TypedExprKind::Unary {
            op: saqima_ast::UnOp::Deref,
            expr,
        } = &target.kind
        {
            self.emit_value(expr);
            self.emit_value(value);
            return;
        }

        self.emit_value(value);
        let Some(place) = self.emit_place(target) else {
            return;
        };
        if place.fields.is_empty() && self.local_is_ref(place.local) {
            let loans = std::mem::take(&mut self.pending);
            let copy_from = match &value.kind {
                TypedExprKind::Local(id) if self.local_is_ref(*id) => Some(*id),
                _ => None,
            };
            let mut sources = Vec::new();
            self.collect_borrow_sources(value, &mut sources);
            self.pending_sources.extend(sources);
            self.define(place.local, copy_from, true, loans, span);
        } else {
            self.pending.clear();
            self.emit(
                NodeKind::Assign {
                    target: place.local,
                },
                span,
            );
        }
    }

    fn define(
        &mut self,
        local: LocalId,
        copy_from: Option<LocalId>,
        initialized: bool,
        loans: Vec<usize>,
        span: Span,
    ) -> usize {
        let id = self.emit(
            NodeKind::Def {
                local,
                copy_from,
                initialized,
            },
            span,
        );
        let hold = self.local_is_ref(local);
        for loan in loans {
            if hold {
                let loan_ref = &mut self.cfg.loans[loan];
                loan_ref.holder = Some(local);
                loan_ref.creation = id;
            }
            // Otherwise keep it as a temporary borrow anchored at the borrow
            // expression itself.
        }
        let sources = std::mem::take(&mut self.pending_sources);
        if hold {
            for source in sources {
                for loan in &mut self.cfg.loans {
                    if loan.holder == Some(source) {
                        loan.holder = Some(local);
                        loan.creation = id;
                    }
                }
            }
        }
        id
    }

    fn emit_if(
        &mut self,
        cond: &TypedExpr,
        then_block: &TypedBlock,
        else_branch: Option<&TypedExpr>,
    ) {
        self.emit_value(cond);
        let Some(cond_end) = self.current else {
            return;
        };
        let then_entry = self.branch_target(NodeKind::Nop, then_block.span, cond_end);
        self.current = Some(then_entry);
        let then_end = self.walk_block(then_block, false);

        let else_label_span = else_branch.map(|expr| expr.span).unwrap_or(cond.span);
        let else_entry = self.branch_target(NodeKind::Nop, else_label_span, cond_end);
        self.current = Some(else_entry);
        let else_end = if let Some(else_branch) = else_branch {
            self.emit_value(else_branch);
            self.current
        } else {
            self.current
        };

        let merge = self.node(NodeKind::Nop, cond.span);
        if let Some(end) = then_end {
            self.cfg.nodes[end].succs.push(merge);
        }
        if let Some(end) = else_end {
            self.cfg.nodes[end].succs.push(merge);
        }
        self.current = Some(merge);
    }

    fn emit_match(&mut self, scrutinee: &TypedExpr, arms: &[crate::TypedArm]) {
        self.emit_value(scrutinee);
        let Some(scrutinee_end) = self.current else {
            return;
        };
        let mut arm_ends = Vec::new();
        for arm in arms {
            let entry = self.branch_target(NodeKind::Nop, arm.span, scrutinee_end);
            self.current = Some(entry);
            let mut bindings = Vec::new();
            self.collect_bindings(&arm.pattern, &mut bindings);
            for local in &bindings {
                self.emit(
                    NodeKind::Def {
                        local: *local,
                        copy_from: None,
                        initialized: true,
                    },
                    arm.span,
                );
            }
            if let Some(guard) = &arm.guard {
                self.emit_value(guard);
            }
            self.emit_value(&arm.body);
            for local in bindings.iter().rev() {
                if self.current.is_some() {
                    self.emit(NodeKind::StorageDead { local: *local }, arm.span);
                }
            }
            arm_ends.push(self.current);
        }
        let merge = self.node(NodeKind::Nop, scrutinee.span);
        for end in arm_ends.into_iter().flatten() {
            self.cfg.nodes[end].succs.push(merge);
        }
        self.current = Some(merge);
    }

    fn collect_bindings(&self, pattern: &TypedPattern, out: &mut Vec<LocalId>) {
        match pattern {
            TypedPattern::Binding(id) => {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            TypedPattern::EnumVariant { fields, .. } => {
                for field in fields {
                    self.collect_bindings(field, out);
                }
            }
            TypedPattern::Struct { fields, .. } => {
                for (_, field) in fields {
                    self.collect_bindings(field, out);
                }
            }
            TypedPattern::Or(alternatives) => {
                for alternative in alternatives {
                    self.collect_bindings(alternative, out);
                }
            }
            TypedPattern::Wildcard | TypedPattern::Int(_) | TypedPattern::Bool(_) => {}
        }
    }

    fn collect_borrow_sources(&self, expr: &TypedExpr, out: &mut Vec<LocalId>) {
        if !ty_contains_borrow(self.program, &expr.ty, &mut BTreeSet::new()) {
            return;
        }
        match &expr.kind {
            TypedExprKind::Local(id) => {
                if !out.contains(id) {
                    out.push(*id);
                }
            }
            TypedExprKind::Field { base, .. } | TypedExprKind::Index { base, .. } => {
                if let Some(root) = root_local(base) {
                    if !out.contains(&root) {
                        out.push(root);
                    }
                } else {
                    self.collect_borrow_sources(base, out);
                }
            }
            TypedExprKind::StructInit { fields, .. } => {
                for (_, value) in fields {
                    self.collect_borrow_sources(value, out);
                }
            }
            TypedExprKind::EnumInit { fields, .. } => {
                for value in fields {
                    self.collect_borrow_sources(value, out);
                }
            }
            TypedExprKind::Array(items) => {
                for item in items {
                    self.collect_borrow_sources(item, out);
                }
            }
            TypedExprKind::Call { args, .. }
            | TypedExprKind::Builtin { args, .. }
            | TypedExprKind::EffectCall { args, .. } => {
                for arg in args {
                    self.collect_borrow_sources(arg, out);
                }
            }
            TypedExprKind::IndirectCall { callee, args } => {
                self.collect_borrow_sources(callee, out);
                for arg in args {
                    self.collect_borrow_sources(arg, out);
                }
            }
            TypedExprKind::DynamicCall { receiver, args, .. } => {
                self.collect_borrow_sources(receiver, out);
                for arg in args {
                    self.collect_borrow_sources(arg, out);
                }
            }
            TypedExprKind::Cast { expr } | TypedExprKind::Try { expr, .. } => {
                self.collect_borrow_sources(expr, out);
            }
            TypedExprKind::Block(block) | TypedExprKind::Scope { block } => {
                if let Some(tail) = &block.tail {
                    self.collect_borrow_sources(tail, out);
                }
            }
            _ => {}
        }
    }

    fn emit_return(&mut self, value: Option<&TypedExpr>, span: Span) {
        let mut returned = None;
        if let Some(value) = value {
            self.emit_value(value);
            if let TypedExprKind::Local(id) = &value.kind {
                if self.local_is_ref(*id) {
                    returned = Some(*id);
                }
            }
        }
        let direct = std::mem::take(&mut self.pending);
        self.emit(NodeKind::Return { returned, direct }, span);
        self.current = None;
        self.pending.clear();
    }

    fn emit_jump(&mut self, break_jump: bool, span: Span) {
        if let Some((break_target, continue_target)) = self.loops.last().copied() {
            let target = if break_jump {
                break_target
            } else {
                continue_target
            };
            let id = self.node(NodeKind::Nop, span);
            self.connect_current(id);
            self.cfg.nodes[id].succs.push(target);
        }
        self.current = None;
        self.pending.clear();
    }

    // ------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------

    fn walk_block(&mut self, block: &TypedBlock, function_body: bool) -> Option<usize> {
        let checkpoint = self.block_locals.len();
        self.block_locals.push(Vec::new());

        for stmt in &block.stmts {
            match stmt {
                TypedStmt::Let { local, init, span } => {
                    self.new_stmt();
                    let mut loans = Vec::new();
                    let mut copy_from = None;
                    if let Some(init) = init {
                        self.emit_value(init);
                        loans = std::mem::take(&mut self.pending);
                        if self.local_is_ref(*local) {
                            let mut sources = Vec::new();
                            self.collect_borrow_sources(init, &mut sources);
                            self.pending_sources.extend(sources);
                        }
                        if let TypedExprKind::Local(id) = &init.kind {
                            if self.local_is_ref(*id) && self.local_is_ref(*local) {
                                copy_from = Some(*id);
                            }
                        }
                    }
                    self.define(*local, copy_from, init.is_some(), loans, *span);
                    if let Some(scope) = self.block_locals.last_mut() {
                        scope.push(*local);
                    }
                    self.end_stmt();
                }
                TypedStmt::Expr(expr) => {
                    self.new_stmt();
                    self.emit_value(expr);
                    self.end_stmt();
                }
                TypedStmt::While { cond, body, span } => {
                    self.new_stmt();
                    self.emit_while(cond, body, *span);
                    self.end_stmt();
                }
                TypedStmt::Loop { body, span } => {
                    self.new_stmt();
                    self.emit_loop(body, *span);
                    self.end_stmt();
                }
                TypedStmt::For {
                    local,
                    iter,
                    body,
                    span,
                } => {
                    self.new_stmt();
                    self.emit_for(*local, iter, body, *span);
                    self.end_stmt();
                }
                TypedStmt::Return(value, span) => {
                    self.new_stmt();
                    self.emit_return(value.as_ref(), *span);
                }
                TypedStmt::Break(span) => {
                    self.new_stmt();
                    self.emit_jump(true, *span);
                }
                TypedStmt::Continue(span) => {
                    self.new_stmt();
                    self.emit_jump(false, *span);
                }
            }
        }

        if let Some(tail) = &block.tail {
            self.emit_value(tail);
            if function_body && self.current.is_some() {
                let ret_is_ref =
                    ty_contains_borrow(self.program, &self.function.ret, &mut BTreeSet::new());
                if ret_is_ref {
                    let mut returned = None;
                    if let TypedExprKind::Local(id) = &tail.kind {
                        if self.local_is_ref(*id) {
                            returned = Some(*id);
                        }
                    }
                    let direct = std::mem::take(&mut self.pending);
                    let id = self.emit(NodeKind::Return { returned, direct }, tail.span);
                    let _ = id;
                    self.current = None;
                }
            }
        }

        let declared = self.block_locals.pop().unwrap_or_default();
        if self.current.is_some() {
            for local in declared.iter().rev() {
                self.emit(NodeKind::StorageDead { local: *local }, block.span);
            }
        }
        self.block_locals.truncate(checkpoint);
        self.current
    }

    fn emit_while(&mut self, cond: &TypedExpr, body: &TypedBlock, span: Span) {
        let Some(entry) = self.current else {
            return;
        };
        let head = self.branch_target(NodeKind::Nop, span, entry);
        self.current = Some(head);
        self.emit_value(cond);
        self.end_stmt();
        let Some(cond_end) = self.current else {
            return;
        };
        let body_entry = self.branch_target(NodeKind::Nop, body.span, cond_end);
        let exit = self.node(NodeKind::Nop, span);
        self.cfg.nodes[cond_end].succs.push(exit);
        self.current = Some(body_entry);
        self.loops.push((exit, head));
        let body_end = self.walk_block(body, false);
        self.loops.pop();
        if let Some(end) = body_end {
            self.cfg.nodes[end].succs.push(head);
        }
        self.current = Some(exit);
    }

    fn emit_loop(&mut self, body: &TypedBlock, span: Span) {
        let Some(entry) = self.current else {
            return;
        };
        let head = self.branch_target(NodeKind::Nop, span, entry);
        let exit = self.node(NodeKind::Nop, span);
        self.current = Some(head);
        self.loops.push((exit, head));
        let body_end = self.walk_block(body, false);
        self.loops.pop();
        if let Some(end) = body_end {
            self.cfg.nodes[end].succs.push(head);
        }
        self.current = Some(exit);
    }

    fn emit_for(&mut self, local: LocalId, iter: &TypedExpr, body: &TypedBlock, span: Span) {
        if let Ty::Array(element, _) = &iter.ty {
            if !self.is_copy(element) {
                self.report(Diagnostic::error(
                    "SAQ1013",
                    format!(
                        "cannot iterate over an array of non-Copy `{}`; iterate over references or move the elements explicitly",
                        element.display()
                    ),
                    span,
                ));
            }
        }
        self.emit_value(iter);
        self.end_stmt();
        let Some(entry) = self.current else {
            return;
        };
        let head = self.branch_target(NodeKind::Nop, span, entry);
        let exit = self.node(NodeKind::Nop, span);
        self.current = Some(head);
        self.emit(
            NodeKind::Def {
                local,
                copy_from: None,
                initialized: true,
            },
            span,
        );
        self.loops.push((exit, head));
        let body_end = self.walk_block(body, false);
        self.loops.pop();
        if let Some(end) = body_end {
            self.cfg.nodes[end].succs.push(head);
        }
        self.current = Some(exit);
    }
}

fn ty_contains_borrow(program: &TypedProgram, ty: &Ty, visiting: &mut BTreeSet<String>) -> bool {
    match ty {
        Ty::Ref { .. } | Ty::Ptr { .. } => true,
        Ty::Array(inner, _) => ty_contains_borrow(program, inner, visiting),
        Ty::Struct(name) => named_type_borrows(program, name, &[], visiting),
        Ty::Enum(name) => named_type_borrows(program, name, &[], visiting),
        Ty::Generic(name, args) => {
            if name == "Box" {
                false
            } else {
                named_type_borrows(program, name, args, visiting)
            }
        }
        _ => false,
    }
}

fn named_type_borrows(
    program: &TypedProgram,
    name: &str,
    args: &[Ty],
    visiting: &mut BTreeSet<String>,
) -> bool {
    let rendered = args.iter().map(Ty::display).collect::<Vec<_>>().join(",");
    let key = format!("{name}<{rendered}>");
    if !visiting.insert(key.clone()) {
        return false;
    }
    let result = if let Some(info) = program.structs.get(name) {
        let substitution: std::collections::BTreeMap<String, Ty> = info
            .generic_params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        info.fields.iter().any(|field| {
            let ty = substitute(&field.ty, &substitution);
            ty_contains_borrow(program, &ty, visiting)
        })
    } else if let Some(info) = program.enums.get(name) {
        let substitution: std::collections::BTreeMap<String, Ty> = info
            .generic_params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        info.variants.iter().any(|variant| {
            variant.fields.iter().any(|ty| {
                let ty = substitute(ty, &substitution);
                ty_contains_borrow(program, &ty, visiting)
            })
        })
    } else {
        false
    };
    visiting.remove(&key);
    result
}

fn root_local(expr: &TypedExpr) -> Option<LocalId> {
    match &expr.kind {
        TypedExprKind::Local(id) => Some(*id),
        TypedExprKind::Field { base, .. }
        | TypedExprKind::Index { base, .. }
        | TypedExprKind::Cast { expr: base } => root_local(base),
        _ => None,
    }
}

// ----------------------------------------------------------------------
// Dataflow analysis
// ----------------------------------------------------------------------

struct FunctionAnalysis<'a> {
    program: &'a TypedProgram,
    function: &'a TypedFunction,
    cfg: &'a Cfg,
    preds: Vec<Vec<usize>>,
    reachable: Vec<bool>,
    live_in: Vec<BTreeSet<LocalId>>,
    maybe_moved_in: Vec<BTreeSet<LocalId>>,
    alive_in: Vec<BTreeSet<LocalId>>,
    init_in: Vec<BTreeSet<LocalId>>,
    class_parent: HashMap<LocalId, LocalId>,
    loan_kills: Vec<Option<usize>>,
    diagnostics: Vec<Diagnostic>,
    reported: HashSet<(String, usize, usize, String)>,
}

impl<'a> FunctionAnalysis<'a> {
    fn new(program: &'a TypedProgram, function: &'a TypedFunction, cfg: &'a Cfg) -> Self {
        let count = cfg.nodes.len();
        let mut preds = vec![Vec::new(); count];
        for (id, node) in cfg.nodes.iter().enumerate() {
            for succ in &node.succs {
                if *succ < count {
                    preds[*succ].push(id);
                }
            }
        }
        let mut reachable = vec![false; count];
        if count > 0 {
            let mut stack = vec![0usize];
            while let Some(id) = stack.pop() {
                if reachable[id] {
                    continue;
                }
                reachable[id] = true;
                for succ in &cfg.nodes[id].succs {
                    if !reachable[*succ] {
                        stack.push(*succ);
                    }
                }
            }
        }
        Self {
            program,
            function,
            cfg,
            preds,
            reachable,
            live_in: vec![BTreeSet::new(); count],
            maybe_moved_in: vec![BTreeSet::new(); count],
            alive_in: vec![BTreeSet::new(); count],
            init_in: vec![BTreeSet::new(); count],
            class_parent: HashMap::new(),
            loan_kills: Vec::new(),
            diagnostics: Vec::new(),
            reported: HashSet::new(),
        }
    }

    fn run(&mut self) {
        self.build_alias_classes();
        self.compute_liveness();
        self.compute_maybe_moved();
        self.compute_alive();
        self.compute_initialized();
        self.check_conflicts();
        self.check_moves_and_assignments();
        self.check_moved_uses();
        self.check_initialized_uses();
        self.check_lifetimes();
    }

    fn local(&self, id: LocalId) -> Option<&'a crate::LocalInfo> {
        self.function.locals.get(id.0 as usize)
    }

    fn local_name(&self, id: LocalId) -> String {
        self.local(id)
            .map(|local| local.name.clone())
            .unwrap_or_else(|| "<local>".to_string())
    }

    fn local_ty(&self, id: LocalId) -> Ty {
        self.local(id)
            .map(|local| local.ty.clone())
            .unwrap_or(Ty::Error)
    }

    fn is_ref_local(&self, id: LocalId) -> bool {
        ty_contains_borrow(self.program, &self.local_ty(id), &mut BTreeSet::new())
    }

    fn is_copy(&self, id: LocalId) -> bool {
        self.program.is_copy(&self.local_ty(id))
    }

    fn param_count(&self) -> usize {
        self.function.params.len()
    }

    fn is_param(&self, id: LocalId) -> bool {
        (id.0 as usize) < self.param_count()
    }

    fn build_alias_classes(&mut self) {
        for node in &self.cfg.nodes {
            if let NodeKind::Def {
                local,
                copy_from: Some(from),
                ..
            } = &node.kind
            {
                if self.is_ref_local(*local) && self.is_ref_local(*from) {
                    self.union(*local, *from);
                }
            }
        }
    }

    fn find(&mut self, id: LocalId) -> LocalId {
        let parent = *self.class_parent.get(&id).unwrap_or(&id);
        if parent == id {
            id
        } else {
            let root = self.find(parent);
            self.class_parent.insert(id, root);
            root
        }
    }

    fn union(&mut self, a: LocalId, b: LocalId) {
        let a = self.find(a);
        let b = self.find(b);
        if a != b {
            self.class_parent.insert(a, b);
        }
    }

    fn class_members(&mut self, id: LocalId) -> Vec<LocalId> {
        let root = self.find(id);
        let mut members = Vec::new();
        let keys: Vec<LocalId> = self.class_parent.keys().copied().collect();
        members.push(root);
        for key in keys {
            if self.find(key) == root && key != root {
                members.push(key);
            }
        }
        members
    }

    fn uses_defs(&self, id: usize) -> (BTreeSet<LocalId>, BTreeSet<LocalId>) {
        let node = &self.cfg.nodes[id];
        let mut uses = BTreeSet::new();
        let mut defs = BTreeSet::new();
        match &node.kind {
            NodeKind::Use { local } | NodeKind::Move { local } => {
                uses.insert(*local);
            }
            NodeKind::Def {
                local, copy_from, ..
            } => {
                defs.insert(*local);
                if let Some(from) = copy_from {
                    uses.insert(*from);
                }
            }
            NodeKind::StorageDead { local } => {
                defs.insert(*local);
            }
            NodeKind::Assign { target } => {
                if self.is_ref_local(*target) {
                    defs.insert(*target);
                }
            }
            NodeKind::Return { returned, .. } => {
                if let Some(returned) = returned {
                    uses.insert(*returned);
                }
            }
            NodeKind::Nop | NodeKind::EndStmt => {}
        }
        (uses, defs)
    }

    fn compute_liveness(&mut self) {
        let count = self.cfg.nodes.len();
        loop {
            let mut changed = false;
            for id in (0..count).rev() {
                if !self.reachable[id] {
                    continue;
                }
                let mut out = BTreeSet::new();
                for succ in &self.cfg.nodes[id].succs {
                    out.extend(self.live_in[*succ].iter().copied());
                }
                let (uses, defs) = self.uses_defs(id);
                let mut live = out;
                for def in defs {
                    live.remove(&def);
                }
                live.extend(uses);
                if self.live_in[id] != live {
                    self.live_in[id] = live;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn compute_maybe_moved(&mut self) {
        let count = self.cfg.nodes.len();
        if count == 0 {
            return;
        }
        let mut out: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); count];
        loop {
            let mut changed = false;
            for id in 0..count {
                if !self.reachable[id] {
                    continue;
                }
                let mut state = BTreeSet::new();
                for pred in &self.preds[id] {
                    state.extend(out[*pred].iter().copied());
                }
                if self.maybe_moved_in[id] != state {
                    self.maybe_moved_in[id] = state.clone();
                    changed = true;
                }
                match &self.cfg.nodes[id].kind {
                    NodeKind::Move { local } => {
                        state.insert(*local);
                    }
                    NodeKind::Def { local, .. } | NodeKind::Assign { target: local } => {
                        state.remove(local);
                    }
                    NodeKind::StorageDead { local } => {
                        state.remove(local);
                    }
                    _ => {}
                }
                if out[id] != state {
                    out[id] = state;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn compute_alive(&mut self) {
        let count = self.cfg.nodes.len();
        if count == 0 {
            return;
        }
        let all: BTreeSet<LocalId> = self.function.locals.iter().map(|local| local.id).collect();
        let params: BTreeSet<LocalId> = all
            .iter()
            .copied()
            .filter(|id| self.is_param(*id))
            .collect();

        // Greatest fixed point: everything not definitely initialized is
        // removed. Nodes are initialized to "all alive"; the entry starts
        // with parameters only.
        let mut alive: Vec<BTreeSet<LocalId>> = vec![all.clone(); count];
        alive[0] = params.clone();
        loop {
            let mut changed = false;
            for id in 0..count {
                if !self.reachable[id] {
                    continue;
                }
                let mut state = alive[id].clone();
                match &self.cfg.nodes[id].kind {
                    NodeKind::Def { local, .. } => {
                        state.insert(*local);
                    }
                    NodeKind::StorageDead { local } => {
                        state.remove(local);
                    }
                    _ => {}
                }
                for succ in &self.cfg.nodes[id].succs {
                    let before = alive[*succ].clone();
                    let mut after = before.clone();
                    after.retain(|local| state.contains(local));
                    if *succ != 0 {
                        // Parameters remain alive even if a path did not
                        // mention them, but all other locals must be alive on
                        // every incoming path.
                        for local in &params {
                            if !state.contains(local) {
                                after.remove(local);
                            }
                        }
                    }
                    if after != before {
                        alive[*succ] = after;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        self.alive_in = alive;
    }

    fn loan_live_at(&mut self, loan_id: usize, node: usize) -> bool {
        let loan = match self.cfg.loans.get(loan_id) {
            Some(loan) => loan.clone(),
            None => return false,
        };
        if node <= loan.creation {
            return false;
        }
        if let Some(holder) = loan.holder {
            if let Some(Some(kill)) = self.loan_kills.get(loan_id) {
                if node >= *kill {
                    return false;
                }
            }
            let members = self.class_members(holder);
            members
                .iter()
                .any(|member| self.live_in[node].contains(member))
        } else {
            if self.cfg.nodes[node].stmt != loan.stmt {
                return false;
            }
            match self.cfg.stmt_ends.get(&loan.stmt) {
                Some(end) => node < *end,
                None => false,
            }
        }
    }

    fn place_name(&self, place: &Place) -> String {
        place.display(self.function)
    }

    fn conflict(a: &Loan, b: &Loan) -> bool {
        a.place.overlaps(&b.place) && (a.mutable || b.mutable)
    }

    fn check_conflicts(&mut self) {
        // Compute, for each holder loan, the first overwrite of the holder.
        let loans = self.cfg.loans.clone();
        let mut kills = vec![None; loans.len()];
        for (index, loan) in loans.iter().enumerate() {
            if let Some(holder) = loan.holder {
                let members = self.class_members(holder);
                for (node_id, node) in self.cfg.nodes.iter().enumerate() {
                    if node_id <= loan.creation {
                        continue;
                    }
                    if let NodeKind::Def {
                        local,
                        copy_from: None,
                        ..
                    } = &node.kind
                    {
                        if members.contains(local) {
                            kills[index] = Some(node_id);
                            break;
                        }
                    }
                }
            }
        }
        self.loan_kills = kills;

        let mut diagnostics = Vec::new();
        for (index, loan) in loans.iter().enumerate() {
            if !self.reachable.get(loan.creation).copied().unwrap_or(false) {
                continue;
            }
            let node = loan.creation;
            let mut conflict = false;
            for (other_index, other) in loans.iter().enumerate() {
                if other_index == index || other.creation > node {
                    continue;
                }
                let live = if other.creation == node {
                    other_index > index
                } else if other.holder.is_none() {
                    other.stmt == loan.stmt
                        && other.creation < node
                        && self
                            .cfg
                            .stmt_ends
                            .get(&other.stmt)
                            .map(|end| node < *end)
                            .unwrap_or(false)
                } else {
                    self.loan_live_at(other_index, node)
                };
                if live && Self::conflict(loan, other) {
                    conflict = true;
                    break;
                }
            }
            if self.maybe_moved_in[node].contains(&loan.place.local) {
                diagnostics.push(Diagnostic::error(
                    "SAQ1013",
                    format!(
                        "cannot borrow moved value `{}`",
                        self.local_name(loan.place.local)
                    ),
                    loan.span,
                ));
                continue;
            }
            if conflict {
                let name = self.place_name(&loan.place);
                let message = if loan.mutable {
                    format!("cannot mutably borrow `{name}` while it is already borrowed")
                } else {
                    format!("cannot immutably borrow `{name}` while it is mutably borrowed")
                };
                diagnostics.push(Diagnostic::error("SAQ1013", message, loan.span));
            }
        }
        for diagnostic in diagnostics {
            self.report(diagnostic);
        }
    }

    fn check_moves_and_assignments(&mut self) {
        let mut diagnostics = Vec::new();
        for (node_id, node) in self.cfg.nodes.iter().enumerate() {
            if !self.reachable[node_id] {
                continue;
            }
            match &node.kind {
                NodeKind::Move { local } => {
                    for (loan_id, loan) in self.cfg.loans.iter().enumerate() {
                        if loan.holder.is_some() && self.loan_live_at(loan_id, node_id) {
                            if loan.place.local == *local {
                                diagnostics.push(Diagnostic::error(
                                    "SAQ1013",
                                    format!(
                                        "cannot move `{}` while it is borrowed",
                                        self.local_name(*local)
                                    ),
                                    node.span,
                                ));
                                break;
                            }
                        } else if loan.holder.is_none()
                            && self.loan_live_at(loan_id, node_id)
                            && loan.place.local == *local
                        {
                            diagnostics.push(Diagnostic::error(
                                "SAQ1013",
                                format!(
                                    "cannot move `{}` while it is borrowed",
                                    self.local_name(*local)
                                ),
                                node.span,
                            ));
                            break;
                        }
                    }
                }
                NodeKind::Assign { target } => {
                    // Assigning to a moved place reinitializes it, so only
                    // outstanding borrows make the assignment invalid.
                    for (loan_id, loan) in self.cfg.loans.iter().enumerate() {
                        if self.loan_live_at(loan_id, node_id) && loan.place.local == *target {
                            diagnostics.push(Diagnostic::error(
                                "SAQ1013",
                                format!(
                                    "cannot assign to `{}` while it is borrowed",
                                    self.local_name(*target)
                                ),
                                node.span,
                            ));
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        for diagnostic in diagnostics {
            self.report(diagnostic);
        }
    }

    fn check_moved_uses(&mut self) {
        let mut diagnostics = Vec::new();
        for (node_id, node) in self.cfg.nodes.iter().enumerate() {
            if !self.reachable[node_id] {
                continue;
            }
            let moved_local = match &node.kind {
                NodeKind::Move { local } => Some(*local),
                NodeKind::Use { local } if !self.is_ref_local(*local) => None,
                _ => None,
            };
            if let Some(local) = moved_local {
                if self.is_copy(local) {
                    continue;
                }
                if self.maybe_moved_in[node_id].contains(&local) {
                    diagnostics.push(Diagnostic::error(
                        "SAQ1013",
                        format!("use of moved value `{}`", self.local_name(local)),
                        node.span,
                    ));
                }
            }
        }
        for diagnostic in diagnostics {
            self.report(diagnostic);
        }
    }

    fn compute_initialized(&mut self) {
        let count = self.cfg.nodes.len();
        if count == 0 {
            return;
        }
        let all: BTreeSet<LocalId> = self.function.locals.iter().map(|local| local.id).collect();
        let params: BTreeSet<LocalId> = all
            .iter()
            .copied()
            .filter(|id| self.is_param(*id))
            .collect();
        let mut init: Vec<BTreeSet<LocalId>> = vec![all; count];
        init[0] = params;
        loop {
            let mut changed = false;
            for id in 0..count {
                if !self.reachable[id] {
                    continue;
                }
                let mut state = init[id].clone();
                match &self.cfg.nodes[id].kind {
                    NodeKind::Def {
                        local, initialized, ..
                    } => {
                        if *initialized {
                            state.insert(*local);
                        } else {
                            state.remove(local);
                        }
                    }
                    NodeKind::Assign { target } => {
                        state.insert(*target);
                    }
                    NodeKind::StorageDead { local } => {
                        state.remove(local);
                    }
                    _ => {}
                }
                for succ in &self.cfg.nodes[id].succs {
                    let before = init[*succ].clone();
                    let mut after = before.clone();
                    after.retain(|local| state.contains(local));
                    if after != before {
                        init[*succ] = after;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        self.init_in = init;
    }

    fn check_initialized_uses(&mut self) {
        let mut diagnostics = Vec::new();
        for (node_id, node) in self.cfg.nodes.iter().enumerate() {
            if !self.reachable[node_id] {
                continue;
            }
            let used = match &node.kind {
                NodeKind::Use { local } | NodeKind::Move { local } => Some(*local),
                _ => None,
            };
            if let Some(local) = used {
                if !self.init_in[node_id].contains(&local) {
                    diagnostics.push(Diagnostic::error(
                        "SAQ1021",
                        format!(
                            "use of possibly-uninitialized value `{}`",
                            self.local_name(local)
                        ),
                        node.span,
                    ));
                }
            }
        }
        for (index, loan) in self.cfg.loans.iter().enumerate() {
            if !self.reachable.get(loan.creation).copied().unwrap_or(false) {
                continue;
            }
            let target = loan.place.local;
            if !self.init_in[loan.creation].contains(&target) {
                diagnostics.push(Diagnostic::error(
                    "SAQ1021",
                    format!(
                        "borrow of possibly-uninitialized value `{}`",
                        self.local_name(target)
                    ),
                    loan.span,
                ));
            }
            let _ = index;
        }
        for diagnostic in diagnostics {
            self.report(diagnostic);
        }
    }

    fn check_lifetimes(&mut self) {
        let mut diagnostics = Vec::new();

        // A reference held by a local must not outlive the referent's storage.
        for (node_id, node) in self.cfg.nodes.iter().enumerate() {
            if !self.reachable[node_id] {
                continue;
            }
            if let NodeKind::Use { local } = &node.kind {
                if !self.is_ref_local(*local) {
                    continue;
                }
                let held = self.held_loans(*local);
                for loan_id in held {
                    if let Some(loan) = self.cfg.loans.get(loan_id) {
                        let target = loan.place.local;
                        if !self.is_param(target)
                            && !self.alive_in[node_id].contains(&target)
                            && self.loan_live_at(loan_id, node_id)
                        {
                            diagnostics.push(Diagnostic::error(
                                "SAQ1020",
                                format!(
                                    "borrowed value `{}` does not live long enough",
                                    self.local_name(target)
                                ),
                                node.span,
                            ));
                            break;
                        }
                    }
                }
            }

            if let NodeKind::Return { returned, direct } = &node.kind {
                for loan_id in direct {
                    if let Some(loan) = self.cfg.loans.get(*loan_id) {
                        let target = loan.place.local;
                        let external = match loan.via {
                            Some(via) => self.is_param(via) || self.held_loans(via).is_empty(),
                            None => false,
                        };
                        if !external {
                            diagnostics.push(Diagnostic::error(
                                "SAQ1020",
                                format!(
                                    "cannot return a reference to local `{}`",
                                    self.local_name(target)
                                ),
                                node.span,
                            ));
                        }
                        if let Some(source_lifetime) = self.return_lifetime_mismatch(loan) {
                            diagnostics.push(Diagnostic::error(
                                "SAQ1020",
                                format!(
                                    "returned reference has lifetime `{}`, but its source parameter has lifetime `{source_lifetime}`",
                                    self.function
                                        .return_lifetime
                                        .as_deref()
                                        .unwrap_or("'static")
                                ),
                                node.span,
                            ));
                        }
                    }
                }
                if let Some(returned) = returned {
                    if let Some(source_lifetime) = self.returned_local_lifetime_mismatch(*returned)
                    {
                        diagnostics.push(Diagnostic::error(
                            "SAQ1020",
                            format!(
                                "returned reference has lifetime `{}`, but its source parameter has lifetime `{source_lifetime}`",
                                self.function
                                    .return_lifetime
                                    .as_deref()
                                    .unwrap_or("'static")
                            ),
                            node.span,
                        ));
                    }
                    for loan_id in self.held_loans(*returned) {
                        if let Some(loan) = self.cfg.loans.get(loan_id) {
                            let target = loan.place.local;
                            if let Some(source_lifetime) = self.return_lifetime_mismatch(loan) {
                                diagnostics.push(Diagnostic::error(
                                    "SAQ1020",
                                    format!(
                                        "returned reference has lifetime `{}`, but its source parameter has lifetime `{source_lifetime}`",
                                        self.function
                                            .return_lifetime
                                            .as_deref()
                                            .unwrap_or("'static")
                                    ),
                                    node.span,
                                ));
                            }
                            if self.is_param(target) {
                                continue;
                            }
                            diagnostics.push(Diagnostic::error(
                                "SAQ1020",
                                format!(
                                    "cannot return a reference to local `{}`",
                                    self.local_name(target)
                                ),
                                node.span,
                            ));
                            break;
                        }
                    }
                }
            }
        }

        // A borrow in a block tail must not point at a local of that block.
        // This is covered by the use/return rules above for reference locals;
        // direct borrows are checked at their return site.

        for diagnostic in diagnostics {
            self.report(diagnostic);
        }
    }

    fn lifetime_outlives(&self, source: &str, target: &str) -> bool {
        if source == target || source == "'static" {
            return true;
        }
        let mut stack = vec![source.to_string()];
        let mut visited = BTreeSet::new();
        while let Some(current) = stack.pop() {
            if !visited.insert(current.clone()) {
                continue;
            }
            let Some(bounds) = self.function.lifetime_bounds.get(&current) else {
                continue;
            };
            for bound in bounds {
                if bound == target || bound == "'static" {
                    return true;
                }
                stack.push(bound.clone());
            }
        }
        false
    }

    fn returned_local_lifetime_mismatch(&self, local: LocalId) -> Option<String> {
        let return_lifetime = self.function.return_lifetime.as_ref()?;
        if !self.is_param(local) {
            return None;
        }
        let param = self.function.params.get(local.0 as usize)?;
        match &param.lifetime {
            Some(lifetime) if self.lifetime_outlives(lifetime, return_lifetime) => None,
            Some(lifetime) => Some(lifetime.clone()),
            None => None,
        }
    }

    fn return_lifetime_mismatch(&self, loan: &Loan) -> Option<String> {
        let return_lifetime = self.function.return_lifetime.as_ref()?;
        let target = loan.place.local;
        if !self.is_param(target) {
            return None;
        }
        let param = self.function.params.get(target.0 as usize)?;
        match &param.lifetime {
            Some(lifetime) if self.lifetime_outlives(lifetime, return_lifetime) => None,
            Some(lifetime) => Some(lifetime.clone()),
            None => None,
        }
    }

    fn held_loans(&mut self, holder: LocalId) -> Vec<usize> {
        let members = self.class_members(holder);
        self.cfg
            .loans
            .iter()
            .enumerate()
            .filter(|(_, loan)| {
                loan.holder
                    .map(|loan_holder| members.contains(&loan_holder))
                    .unwrap_or(false)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        let key = (
            diagnostic.code.clone(),
            diagnostic.span.map(|span| span.start).unwrap_or(0),
            diagnostic.span.map(|span| span.end).unwrap_or(0),
            diagnostic.message.clone(),
        );
        if self.reported.insert(key) {
            self.diagnostics.push(diagnostic);
        }
    }
}
