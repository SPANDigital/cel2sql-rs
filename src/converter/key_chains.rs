//! Key chains (SPEC.md, "JSON key chains").
//!
//! A key of a JSON value is read as a field, `tree.a`, or by index with a
//! string literal, `tree["a"]`, and the two are one step. Before conversion
//! every such index is made the field of its name, so that a chain in any
//! mix of the two forms, `tree["a"]["b"]`, `tree.a["b"]`,
//! `product.metadata["specs"].color`, is converted by the code that converts
//! the field chain, and gives its SQL wherever it stands.
//!
//! An index is folded where its chain, read through fields and string
//! indexes, starts at a JSON variable, or at a table whose first key is a
//! JSON column: a chain is read as a JSON column only when its root is the
//! table itself, so `t.rows[0]["a"]` stops at the numeric index and keeps
//! its form. A name bound by an enclosing comprehension is no JSON variable,
//! and its chains keep their form too. Each chain is classified once, from
//! its top, so the pass is linear in the size of the expression.

use std::collections::HashSet;
use std::rc::Rc;

use cel::IdedExpr;
use cel::common::ast::{Expr, SelectExpr};

use super::Converter;
use super::names::{children, children_mut};
use crate::ast::{self, op};

/// The operand of `e` if `e` is a step of a chain: a field (a `has()` test
/// included), or an index by a string literal.
pub(super) fn step_operand(e: &IdedExpr) -> Option<&IdedExpr> {
    match &e.expr {
        Expr::Select(s) => Some(&s.operand),
        Expr::Call(c) => string_index(c).map(|_| &c.args[0]),
        _ => None,
    }
}

/// The key of an index by a string literal.
fn string_index(c: &cel::common::ast::CallExpr) -> Option<&str> {
    match (c.func_name.as_str(), c.target.as_deref(), &c.args[..]) {
        (op::INDEX, None, [_, key]) => ast::string_literal(key),
        _ => None,
    }
}

/// The key a step reads: a field's name or an index's string literal.
fn step_key(e: &IdedExpr) -> Option<&str> {
    match &e.expr {
        Expr::Select(s) => Some(&s.field),
        Expr::Call(c) => string_index(c),
        _ => None,
    }
}

impl Converter {
    /// `root` with every string index of a JSON value made the field of its
    /// name, or `None` where there is none.
    pub(super) fn fold_key_chains(&self, root: &IdedExpr) -> Option<IdedExpr> {
        let mut indexes = HashSet::new();
        // Each node with the names bound around it, shared by its operands.
        let mut stack: Vec<(&IdedExpr, Rc<Vec<&str>>)> = vec![(root, Rc::new(Vec::new()))];
        while let Some((e, scope)) = stack.pop() {
            if step_operand(e).is_some() {
                // The whole chain, from its top: its steps, then its root.
                let mut steps = Vec::new();
                let mut cur = e;
                while let Some(operand) = step_operand(cur) {
                    steps.push(cur);
                    cur = operand;
                }
                let first_key = steps.last().and_then(|s| step_key(s));
                if self.chain_reads_json(cur, first_key, &scope) {
                    indexes.extend(
                        steps
                            .iter()
                            .filter(|s| matches!(s.expr, Expr::Call(_)))
                            .map(|s| s.id),
                    );
                }
                // The key of an index is a literal: only the root is left.
                stack.push((cur, scope));
                continue;
            }
            match &e.expr {
                Expr::Comprehension(c) => {
                    stack.push((&c.iter_range, scope.clone()));
                    stack.push((&c.accu_init, scope.clone()));
                    let mut inner = (*scope).clone();
                    inner.push(&c.iter_var);
                    inner.push(&c.accu_var);
                    inner.extend(c.iter_var2.as_deref());
                    let inner = Rc::new(inner);
                    for body in [&c.loop_cond, &c.loop_step, &c.result] {
                        stack.push((body, inner.clone()));
                    }
                }
                _ => stack.extend(children(e).into_iter().map(|x| (x, scope.clone()))),
            }
        }
        if indexes.is_empty() {
            return None;
        }
        let mut folded = root.clone();
        let mut stack = vec![&mut folded];
        while let Some(e) = stack.pop() {
            if indexes.contains(&e.id) {
                if let Expr::Call(c) = &mut e.expr {
                    let field = string_index(c).unwrap_or_default().to_string();
                    let operand = c.args.swap_remove(0);
                    e.expr = Expr::Select(SelectExpr {
                        operand: Box::new(operand),
                        field,
                        test: false,
                    });
                }
            }
            stack.extend(children_mut(e));
        }
        Some(folded)
    }

    /// Whether a chain whose root is `root` and whose first key is
    /// `first_key` reads a JSON value: `root` is a JSON variable, or a table
    /// whose column `first_key` is JSON, and is not bound in `scope`.
    fn chain_reads_json(&self, root: &IdedExpr, first_key: Option<&str>, scope: &[&str]) -> bool {
        let Some(name) = ast::ident(root) else {
            return false;
        };
        if scope.contains(&name) {
            return false;
        }
        self.is_json_variable_name(name)
            || first_key.is_some_and(|key| self.is_field_json(name, key))
    }
}
