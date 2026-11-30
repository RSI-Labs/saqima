//! AST scans for constructs that cannot safely cross a `catch` boundary.

use saqima_ast::{Block, Expr, Item, Stmt};

pub(crate) fn block_has_catch_exit(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_catch_exit)
}

fn stmt_has_catch_exit(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Let(stmt) => stmt.init.as_ref().is_some_and(expr_has_catch_exit),
        Stmt::Expr { expr, .. } => expr_has_catch_exit(expr),
        Stmt::Return(..) | Stmt::Break(..) | Stmt::Continue(..) => true,
        Stmt::Item(Item::Fn(_)) => false,
        Stmt::Item(_) => false,
    }
}

fn expr_has_catch_exit(expr: &Expr) -> bool {
    match expr {
        Expr::Return(..) | Expr::Break(..) | Expr::Continue(..) | Expr::Try { .. } => true,
        Expr::Call { callee, args, .. } => {
            expr_has_catch_exit(callee) || args.iter().any(expr_has_catch_exit)
        }
        Expr::Binary { lhs, rhs, .. } => expr_has_catch_exit(lhs) || expr_has_catch_exit(rhs),
        Expr::Unary { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Await { expr, .. }
        | Expr::Paren(expr, _) => expr_has_catch_exit(expr),
        Expr::Assign { target, value, .. } => {
            expr_has_catch_exit(target) || expr_has_catch_exit(value)
        }
        Expr::Field { base, .. } => expr_has_catch_exit(base),
        Expr::Index { base, index, .. } => expr_has_catch_exit(base) || expr_has_catch_exit(index),
        Expr::StructInit { fields, .. } => {
            fields.iter().any(|field| expr_has_catch_exit(&field.value))
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            expr_has_catch_exit(cond)
                || block_has_catch_exit(then_branch)
                || else_branch
                    .as_ref()
                    .is_some_and(|branch| expr_has_catch_exit(branch))
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            expr_has_catch_exit(scrutinee)
                || arms.iter().any(|arm| {
                    arm.guard.as_ref().is_some_and(expr_has_catch_exit)
                        || expr_has_catch_exit(&arm.body)
                })
        }
        Expr::While { cond, body, .. } => expr_has_catch_exit(cond) || block_has_catch_exit(body),
        Expr::Loop { body, .. } => block_has_catch_exit(body),
        Expr::For { iter, body, .. } => expr_has_catch_exit(iter) || block_has_catch_exit(body),
        Expr::Handle { handler, body, .. } => {
            expr_has_catch_exit(handler) || block_has_catch_exit(body)
        }
        Expr::Catch { body, handler, .. } => {
            block_has_catch_exit(body) || block_has_catch_exit(handler)
        }
        Expr::Block(block)
        | Expr::AsyncBlock { block, .. }
        | Expr::Scope { block, .. }
        | Expr::Process { block, .. } => block_has_catch_exit(block),
        Expr::Tuple(items, _) | Expr::Array { items, .. } => items.iter().any(expr_has_catch_exit),
        Expr::Range { start, end, .. } => {
            start
                .as_ref()
                .is_some_and(|value| expr_has_catch_exit(value))
                || end.as_ref().is_some_and(|value| expr_has_catch_exit(value))
        }
        Expr::Literal(_) | Expr::Path(_) => false,
    }
}
