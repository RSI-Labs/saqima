//! A small, intentionally conservative ownership checker.
//!
//! v0 catches the errors that matter most for a first compiler:
//!
//! * use after move;
//! * moving or assigning a value while it is borrowed;
//! * taking a mutable borrow while another borrow is live;
//! * taking a mutable borrow of an immutable local.
//!
//! Borrows are statement-scoped in this version. Full NLL region inference is
//! a later milestone; the typed AST already carries the information it needs.

use std::collections::HashSet;

use saqima_common::Diagnostic;

use crate::hir::{
    LocalId, TypedBlock, TypedExpr, TypedExprKind, TypedFunction, TypedPattern, TypedProgram,
    TypedStmt,
};
use crate::Ty;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Value,
    Place,
}

#[derive(Debug, Clone)]
struct Borrow {
    target: LocalId,
    mutable: bool,
    holder: Option<LocalId>,
}

pub fn check_ownership(program: &TypedProgram) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for function in program.functions.values() {
        let mut checker = OwnershipChecker {
            program,
            function,
            moved: HashSet::new(),
            borrows: Vec::new(),
            diagnostics: Vec::new(),
        };
        checker.check_block(&function.body);
        diagnostics.extend(checker.diagnostics);
    }
    diagnostics
}

struct OwnershipChecker<'a> {
    program: &'a TypedProgram,
    function: &'a TypedFunction,
    moved: HashSet<LocalId>,
    borrows: Vec<Borrow>,
    diagnostics: Vec<Diagnostic>,
}

impl OwnershipChecker<'_> {
    fn is_copy(&self, ty: &Ty) -> bool {
        self.program.is_copy(ty)
    }

    fn local_mutable(&self, id: LocalId) -> bool {
        self.function
            .locals
            .get(id.0 as usize)
            .map(|local| local.mutable)
            .unwrap_or(false)
    }

    fn local_ty(&self, id: LocalId) -> Ty {
        self.function
            .locals
            .get(id.0 as usize)
            .map(|local| local.ty.clone())
            .unwrap_or(Ty::Error)
    }

    fn check_block(&mut self, block: &TypedBlock) {
        let checkpoint = self.borrows.len();
        for stmt in &block.stmts {
            self.check_stmt(stmt);
            // Borrows held by a named reference live until the end of the
            // block; temporary borrows expire at the end of the statement.
            self.borrows.retain(|borrow| borrow.holder.is_some());
        }
        if let Some(tail) = &block.tail {
            self.check_expr(tail, Access::Value);
        }
        self.borrows.truncate(checkpoint);
    }

    fn check_stmt(&mut self, stmt: &TypedStmt) {
        match stmt {
            TypedStmt::Let { local, init, .. } => {
                if let Some(init) = init {
                    self.check_expr(init, Access::Value);
                    self.attach_holder(init, *local);
                }
                self.moved.remove(local);
            }
            TypedStmt::Expr(expr) => self.check_expr(expr, Access::Value),
            TypedStmt::While { cond, body, .. } => {
                self.check_expr(cond, Access::Value);
                let before = self.moved.clone();
                self.check_block(body);
                self.moved = before;
            }
            TypedStmt::Loop { body, .. } => {
                let before = self.moved.clone();
                self.check_block(body);
                self.moved = before;
            }
            TypedStmt::For { iter, body, .. } => {
                self.check_expr(iter, Access::Value);
                let before = self.moved.clone();
                self.check_block(body);
                self.moved = before;
            }
            TypedStmt::Return(value, _) => {
                if let Some(value) = value {
                    self.check_expr(value, Access::Value);
                }
            }
            TypedStmt::Break(_) | TypedStmt::Continue(_) => {}
        }
    }

    fn check_expr(&mut self, expr: &TypedExpr, access: Access) {
        match &expr.kind {
            TypedExprKind::Local(id) => {
                if access == Access::Value {
                    self.use_local(*id, expr.span);
                }
            }
            TypedExprKind::Function(_) | TypedExprKind::Unit | TypedExprKind::Error => {}
            TypedExprKind::Int(_)
            | TypedExprKind::Float(_)
            | TypedExprKind::Bool(_)
            | TypedExprKind::Char(_)
            | TypedExprKind::Str(_) => {}
            TypedExprKind::Call { args, .. } | TypedExprKind::Builtin { args, .. } => {
                for arg in args {
                    self.check_expr(arg, Access::Value);
                }
            }
            TypedExprKind::Binary { lhs, rhs, .. } => {
                self.check_expr(lhs, Access::Value);
                self.check_expr(rhs, Access::Value);
            }
            TypedExprKind::Unary { op, expr: inner } => match op {
                saqima_ast::UnOp::Ref => {
                    self.check_expr(inner, Access::Place);
                    self.add_borrow(inner, false, expr.span);
                }
                saqima_ast::UnOp::RefMut => {
                    self.check_expr(inner, Access::Place);
                    self.add_borrow(inner, true, expr.span);
                }
                _ => self.check_expr(inner, Access::Value),
            },
            TypedExprKind::Assign { target, value } => {
                self.check_expr(target, Access::Place);
                if let Some(root) = root_local(target) {
                    if !self.borrows.is_empty()
                        && self.borrows.iter().any(|borrow| borrow.target == root)
                    {
                        self.diagnostics.push(Diagnostic::error(
                            "SAQ1013",
                            "cannot assign while the value is borrowed",
                            expr.span,
                        ));
                    }
                    self.moved.remove(&root);
                }
                self.check_expr(value, Access::Value);
            }
            TypedExprKind::Field { base, .. } => self.check_expr(base, Access::Place),
            TypedExprKind::Index { base, index } => {
                self.check_expr(base, Access::Place);
                self.check_expr(index, Access::Value);
            }
            TypedExprKind::Array(items) => {
                for item in items {
                    self.check_expr(item, Access::Value);
                }
            }
            TypedExprKind::StructInit { fields, .. } => {
                for (_, value) in fields {
                    self.check_expr(value, Access::Value);
                }
            }
            TypedExprKind::EnumInit { fields, .. } => {
                for value in fields {
                    self.check_expr(value, Access::Value);
                }
            }
            TypedExprKind::If {
                cond,
                then_block,
                else_branch,
            } => {
                self.check_expr(cond, Access::Value);
                let before = self.moved.clone();
                self.check_block(then_block);
                let then_moved = self.moved.clone();
                self.moved = before.clone();
                if let Some(else_branch) = else_branch {
                    self.check_expr(else_branch, Access::Value);
                    let else_moved = self.moved.clone();
                    self.moved = intersection(&then_moved, &else_moved);
                } else {
                    self.moved = before;
                }
            }
            TypedExprKind::Match { scrutinee, arms } => {
                self.check_expr(scrutinee, Access::Value);
                let before = self.moved.clone();
                let mut after: Option<HashSet<LocalId>> = None;
                for arm in arms {
                    self.moved = before.clone();
                    self.check_pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.check_expr(guard, Access::Value);
                    }
                    self.check_expr(&arm.body, Access::Value);
                    after = Some(match after {
                        None => self.moved.clone(),
                        Some(previous) => intersection(&previous, &self.moved),
                    });
                }
                self.moved = after.unwrap_or(before);
            }
            TypedExprKind::Block(block) => self.check_block(block),
            TypedExprKind::Await { expr: inner } | TypedExprKind::Try { expr: inner } => {
                self.check_expr(inner, Access::Value)
            }
            TypedExprKind::Cast { expr: inner } => self.check_expr(inner, Access::Value),
            TypedExprKind::Return(value) => {
                if let Some(value) = value {
                    self.check_expr(value, Access::Value);
                }
            }
            TypedExprKind::Break | TypedExprKind::Continue => {}
        }
    }

    fn check_pattern(&mut self, pattern: &TypedPattern) {
        match pattern {
            TypedPattern::Binding(id) => {
                self.moved.remove(id);
            }
            TypedPattern::EnumVariant { fields, .. } => {
                for field in fields {
                    self.check_pattern(field);
                }
            }
            TypedPattern::Struct { fields, .. } => {
                for (_, field) in fields {
                    self.check_pattern(field);
                }
            }
            TypedPattern::Wildcard | TypedPattern::Int(_) | TypedPattern::Bool(_) => {}
        }
    }

    fn use_local(&mut self, id: LocalId, span: saqima_common::Span) {
        let ty = self.local_ty(id);
        if self.is_copy(&ty) {
            return;
        }
        if self.moved.contains(&id) {
            self.diagnostics.push(Diagnostic::error(
                "SAQ1013",
                format!(
                    "use of moved value `{}`",
                    self.function
                        .locals
                        .get(id.0 as usize)
                        .map(|local| local.name.as_str())
                        .unwrap_or("<local>")
                ),
                span,
            ));
            return;
        }
        if self.borrows.iter().any(|borrow| borrow.target == id) {
            self.diagnostics.push(Diagnostic::error(
                "SAQ1013",
                "cannot move a value while it is borrowed",
                span,
            ));
            return;
        }
        self.moved.insert(id);
    }

    fn add_borrow(&mut self, expr: &TypedExpr, mutable: bool, span: saqima_common::Span) {
        let Some(target) = root_local(expr) else {
            return;
        };
        if self.moved.contains(&target) {
            self.diagnostics.push(Diagnostic::error(
                "SAQ1013",
                "cannot borrow a moved value",
                span,
            ));
            return;
        }
        if mutable && !self.local_mutable(target) {
            self.diagnostics.push(Diagnostic::error(
                "SAQ1009",
                "cannot mutably borrow an immutable local",
                span,
            ));
        }
        if let Some(existing) = self.borrows.iter().find(|borrow| borrow.target == target) {
            if existing.mutable || mutable {
                self.diagnostics.push(Diagnostic::error(
                    "SAQ1013",
                    if mutable {
                        "cannot mutably borrow while another borrow is live"
                    } else {
                        "cannot immutably borrow while a mutable borrow is live"
                    },
                    span,
                ));
                return;
            }
        }
        self.borrows.push(Borrow {
            target,
            mutable,
            holder: None,
        });
    }

    fn attach_holder(&mut self, init: &TypedExpr, holder: LocalId) {
        let TypedExprKind::Unary { op, expr } = &init.kind else {
            return;
        };
        if !matches!(op, saqima_ast::UnOp::Ref | saqima_ast::UnOp::RefMut) {
            return;
        }
        let Some(target) = root_local(expr) else {
            return;
        };
        if let Some(borrow) = self
            .borrows
            .iter_mut()
            .rev()
            .find(|borrow| borrow.target == target && borrow.holder.is_none())
        {
            borrow.holder = Some(holder);
        }
    }
}

fn root_local(expr: &TypedExpr) -> Option<LocalId> {
    match &expr.kind {
        TypedExprKind::Local(id) => Some(*id),
        TypedExprKind::Field { base, .. } | TypedExprKind::Index { base, .. } => root_local(base),
        _ => None,
    }
}

fn intersection(a: &HashSet<LocalId>, b: &HashSet<LocalId>) -> HashSet<LocalId> {
    a.intersection(b).copied().collect()
}
