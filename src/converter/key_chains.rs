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
use crate::error::Error;

/// The operand of `e` if `e` is a step of a chain: a field (a `has()` test
/// included), an index by a string literal, or a list index by an int
/// literal (SPEC.md, "JSON key chains", "A chain after a list index").
pub(super) fn step_operand(e: &IdedExpr) -> Option<&IdedExpr> {
    match &e.expr {
        Expr::Select(s) => Some(&s.operand),
        Expr::Call(c) if string_index(c).is_some() || list_index(c).is_some() => Some(&c.args[0]),
        _ => None,
    }
}

/// The index of a list index by an int literal.
fn list_index(c: &cel::common::ast::CallExpr) -> Option<i64> {
    match (c.func_name.as_str(), c.target.as_deref(), &c.args[..]) {
        (op::INDEX, None, [_, index]) => super::json::interior_index(index),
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
    /// name, or `None` where there is none. Each key is checked as a plain
    /// name before it is folded: a field is never made of a key such as
    /// `"[0]"`, `"a'b"` or `"a.b"`, which fails with `invalid-field-name`
    /// (SPEC.md, "JSON keys").
    pub(super) fn fold_key_chains(&self, root: &IdedExpr) -> Result<Option<IdedExpr>, Error> {
        let mut indexes = HashSet::new();
        // Each node with the names bound around it, shared by its operands:
        // each name, and whether its values are JSON values.
        let mut stack: Vec<(&IdedExpr, Rc<Scope>)> = vec![(root, Rc::new(Vec::new()))];
        while let Some((e, scope)) = stack.pop() {
            if step_operand(e).is_some() {
                let (steps, cur) = chain_steps(e);
                // A list index next to the root reads the root as a list,
                // and the chain is left as it is.
                let first_key = steps.last().and_then(|s| step_key(s));
                if first_key.is_some() && self.chain_reads_json(cur, first_key, &scope) {
                    for s in &steps {
                        if let Expr::Call(c) = &s.expr {
                            if let Some(key) = string_index(c) {
                                self.d.validate_key_name(key)?;
                                indexes.insert(s.id);
                            }
                        }
                    }
                }
                // The key of an index is a literal: only the root is left.
                stack.push((cur, scope));
                continue;
            }
            match &e.expr {
                Expr::Comprehension(c) => {
                    stack.push((&c.iter_range, scope.clone()));
                    stack.push((&c.accu_init, scope.clone()));
                    // The elements of a list held in JSON are JSON values
                    // (SPEC.md, "JSON key chains", "Chains on loop
                    // elements"); the list is read in the scope around.
                    let elements_json = self.range_is_json(&c.iter_range, &scope);
                    let mut inner = (*scope).clone();
                    inner.push((&c.iter_var, elements_json && c.iter_var2.is_none()));
                    inner.push((&c.accu_var, false));
                    if let Some(v2) = c.iter_var2.as_deref() {
                        inner.push((v2, false));
                    }
                    let inner = Rc::new(inner);
                    for body in [&c.loop_cond, &c.loop_step, &c.result] {
                        stack.push((body, inner.clone()));
                    }
                }
                _ => stack.extend(children(e).into_iter().map(|x| (x, scope.clone()))),
            }
        }
        if indexes.is_empty() {
            return Ok(None);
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
        Ok(Some(folded))
    }

    /// Whether a chain whose root is `root` and whose first key is
    /// `first_key` reads a JSON value: `root` is a JSON variable, or a table
    /// whose column `first_key` is JSON, and is not bound in `scope`; or
    /// `root` is bound in `scope` to the elements of a list held in JSON.
    fn chain_reads_json(&self, root: &IdedExpr, first_key: Option<&str>, scope: &Scope) -> bool {
        let Some(name) = ast::ident(root) else {
            return false;
        };
        if let Some((_, json)) = scope.iter().rev().find(|(n, _)| *n == name) {
            return *json;
        }
        self.is_json_variable_name(name)
            || first_key.is_some_and(|key| self.is_field_json(name, key))
    }

    /// Whether the list `range` of a comprehension is held in JSON, read in
    /// `scope`: a chain of keys that reads a JSON value (a repeated JSON
    /// column, a list under a JSON column, a list in a JSON variable or in
    /// an element of a JSON list), or a `dyn` JSON variable itself.
    fn range_is_json(&self, range: &IdedExpr, scope: &Scope) -> bool {
        if let Some(name) = ast::ident(range) {
            return !scope.iter().any(|(n, _)| *n == name) && self.is_dyn_json_variable(name);
        }
        if step_operand(range).is_none() {
            return false;
        }
        let (steps, cur) = chain_steps(range);
        let first_key = steps.last().and_then(|s| step_key(s));
        first_key.is_some() && self.chain_reads_json(cur, first_key, scope)
    }
}

/// The names bound around a node, and whether each ranges over JSON values.
type Scope<'e> = Vec<(&'e str, bool)>;

/// The steps of the chain whose top is `e`, from the top, and its root.
fn chain_steps(e: &IdedExpr) -> (Vec<&IdedExpr>, &IdedExpr) {
    let mut steps = Vec::new();
    let mut cur = e;
    while let Some(operand) = step_operand(cur) {
        steps.push(cur);
        cur = operand;
    }
    (steps, cur)
}
