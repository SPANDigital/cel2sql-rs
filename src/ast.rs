//! Reading the parsed CEL expression: the shapes the converter looks for.
//!
//! The `cel` crate's parser expands macros, as cel-go's does: `has(a.b)` is a
//! field selection marked as a test, and `all`, `exists`, `exists_one`, `map`
//! and `filter` are comprehensions. [`Comp`] recognises the comprehension
//! each macro expands to.

use cel::IdedExpr;
use cel::common::ast::{Expr, LiteralValue, operators};

/// The operator names of the calls the converter handles specially.
pub(crate) mod op {
    pub use cel::common::ast::operators::{
        ADD, CONDITIONAL, DIVIDE, EQUALS, GREATER, GREATER_EQUALS, IN, INDEX, LESS, LESS_EQUALS,
        LOGICAL_AND, LOGICAL_NOT, LOGICAL_OR, MODULO, MULTIPLY, NEGATE, NOT_EQUALS,
    };
    /// Subtraction (`cel` spells the constant `SUBSTRACT`).
    pub const SUBTRACT: &str = cel::common::ast::operators::SUBSTRACT;
}

/// A call: its function name, its target (for `x.f(...)`) and its arguments.
pub(crate) fn call(e: &IdedExpr) -> Option<(&str, Option<&IdedExpr>, &[IdedExpr])> {
    match &e.expr {
        Expr::Call(c) => Some((c.func_name.as_str(), c.target.as_deref(), &c.args)),
        _ => None,
    }
}

/// The function name of a call without a target, or of an operator.
pub(crate) fn func_name(e: &IdedExpr) -> Option<&str> {
    match &e.expr {
        Expr::Call(c) => Some(c.func_name.as_str()),
        _ => None,
    }
}

/// The two operands of the binary operator `name`.
pub(crate) fn binary<'a>(e: &'a IdedExpr, name: &str) -> Option<(&'a IdedExpr, &'a IdedExpr)> {
    match call(e) {
        Some((f, None, [l, r])) if f == name => Some((l, r)),
        _ => None,
    }
}

/// The operand of the unary operator `name`.
pub(crate) fn unary<'a>(e: &'a IdedExpr, name: &str) -> Option<&'a IdedExpr> {
    match call(e) {
        Some((f, None, [x])) if f == name => Some(x),
        _ => None,
    }
}

/// A method call `target.name(args)`.
pub(crate) fn method(e: &IdedExpr) -> Option<(&str, &IdedExpr, &[IdedExpr])> {
    match call(e) {
        Some((f, Some(t), args)) => Some((f, t, args)),
        _ => None,
    }
}

/// A global function call `name(args)` that is not an operator.
pub(crate) fn function(e: &IdedExpr) -> Option<(&str, &[IdedExpr])> {
    match call(e) {
        Some((f, None, args)) if precedence(f) == 0 => Some((f, args)),
        _ => None,
    }
}

pub(crate) fn ident(e: &IdedExpr) -> Option<&str> {
    match &e.expr {
        Expr::Ident(n) => Some(n.as_str()),
        _ => None,
    }
}

/// A field selection `operand.field`, not a `has()` test.
pub(crate) fn select(e: &IdedExpr) -> Option<(&IdedExpr, &str)> {
    match &e.expr {
        Expr::Select(s) if !s.test => Some((&s.operand, s.field.as_str())),
        _ => None,
    }
}

/// The `operand.field` tested by `has(operand.field)`.
pub(crate) fn has_test(e: &IdedExpr) -> Option<(&IdedExpr, &str)> {
    match &e.expr {
        Expr::Select(s) if s.test => Some((&s.operand, s.field.as_str())),
        _ => None,
    }
}

pub(crate) fn literal(e: &IdedExpr) -> Option<&LiteralValue> {
    match &e.expr {
        Expr::Literal(l) => Some(l),
        _ => None,
    }
}

pub(crate) fn int_literal(e: &IdedExpr) -> Option<i64> {
    match literal(e) {
        Some(LiteralValue::Int(i)) => Some(*i.inner()),
        _ => None,
    }
}

pub(crate) fn string_literal(e: &IdedExpr) -> Option<&str> {
    match literal(e) {
        Some(LiteralValue::String(s)) => Some(s.inner()),
        _ => None,
    }
}

pub(crate) fn bool_literal(e: &IdedExpr) -> Option<bool> {
    match literal(e) {
        Some(LiteralValue::Boolean(b)) => Some(*b.inner()),
        _ => None,
    }
}

pub(crate) fn is_null_literal(e: &IdedExpr) -> bool {
    matches!(literal(e), Some(LiteralValue::Null))
}

pub(crate) fn is_bytes_literal(e: &IdedExpr) -> bool {
    matches!(literal(e), Some(LiteralValue::Bytes(_)))
}

/// An int, uint or double literal.
pub(crate) fn is_numeric_literal(e: &IdedExpr) -> bool {
    matches!(
        literal(e),
        Some(LiteralValue::Int(_) | LiteralValue::UInt(_) | LiteralValue::Double(_))
    )
}

pub(crate) fn list(e: &IdedExpr) -> Option<&[IdedExpr]> {
    match &e.expr {
        Expr::List(l) => Some(&l.elements),
        _ => None,
    }
}

/// The precedence of an operator, as cel-go numbers it: a higher number binds
/// more loosely. 0 for anything that is not an operator.
pub(crate) fn precedence(func: &str) -> u8 {
    match func {
        operators::CONDITIONAL => 8,
        operators::LOGICAL_OR => 7,
        operators::LOGICAL_AND => 6,
        operators::EQUALS
        | operators::NOT_EQUALS
        | operators::LESS
        | operators::LESS_EQUALS
        | operators::GREATER
        | operators::GREATER_EQUALS
        | operators::IN => 5,
        operators::ADD | operators::SUBSTRACT => 4,
        operators::MULTIPLY | operators::DIVIDE | operators::MODULO => 3,
        operators::LOGICAL_NOT | operators::NEGATE => 2,
        operators::INDEX | operators::OPT_INDEX | operators::OPT_SELECT => 1,
        _ => 0,
    }
}

/// Whether `e` is an operator call of two or more operands (cel-go's
/// "complex operator").
pub(crate) fn is_complex_operator(e: &IdedExpr) -> bool {
    matches!(call(e), Some((_, None, args)) if args.len() >= 2)
}

/// Whether `e`, as an operand of `op`, binds more loosely than `op` and so
/// needs parentheses; on the right of an operator that groups left to right,
/// one of the same precedence does too.
pub(crate) fn operand_needs_parens(op: &str, e: &IdedExpr, right: bool) -> bool {
    let Some((f, None, args)) = call(e) else {
        return false;
    };
    if args.len() < 2 {
        return false;
    }
    let (p_op, p_e) = (precedence(op), precedence(f));
    if p_e == 0 {
        return false;
    }
    p_op < p_e
        || (right && p_op == p_e && op != operators::LOGICAL_AND && op != operators::LOGICAL_OR)
}

/// Whether `e` is a binary operator or a conditional.
pub(crate) fn is_binary_or_ternary(e: &IdedExpr) -> bool {
    matches!(call(e), Some((f, None, args)) if args.len() >= 2 && precedence(f) > 1)
}

/// What a comprehension is, by the macro it was expanded from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompKind {
    All,
    Exists,
    ExistsOne,
    /// `map(x, t)`.
    Map,
    /// `map(x, p, t)`.
    MapFilter,
    /// `filter(x, p)`.
    Filter,
}

impl CompKind {
    /// The macro's name, for messages.
    pub(crate) fn name(self) -> &'static str {
        match self {
            CompKind::All => "all",
            CompKind::Exists => "exists",
            CompKind::ExistsOne => "exists_one",
            CompKind::Map | CompKind::MapFilter => "map",
            CompKind::Filter => "filter",
        }
    }

    /// The constant value over an empty list, for the macros that give a
    /// boolean (conformance SPEC.md, "Empty lists").
    pub(crate) fn empty_value(self) -> Option<bool> {
        match self {
            CompKind::All => Some(true),
            CompKind::Exists | CompKind::ExistsOne => Some(false),
            _ => None,
        }
    }

    pub(crate) fn gives_list(self) -> bool {
        matches!(self, CompKind::Map | CompKind::MapFilter | CompKind::Filter)
    }
}

/// A comprehension recognised as the expansion of a standard macro.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Comp<'a> {
    pub kind: CompKind,
    /// The list iterated over.
    pub range: &'a IdedExpr,
    pub var: &'a str,
    /// The predicate of `all`/`exists`/`exists_one`/`filter`, or the filter
    /// of `map(x, p, t)`.
    pub pred: Option<&'a IdedExpr>,
    /// The transform of `map`.
    pub transform: Option<&'a IdedExpr>,
}

impl<'a> Comp<'a> {
    /// The expressions of the body, which may read the variable.
    pub(crate) fn body(&self) -> Vec<&'a IdedExpr> {
        self.pred
            .iter()
            .chain(self.transform.iter())
            .copied()
            .collect()
    }
}

/// The macro the comprehension `e` was expanded from, or `None` for one that
/// is not a standard single-variable macro.
pub(crate) fn comprehension<'a>(e: &'a IdedExpr) -> Option<Comp<'a>> {
    let Expr::Comprehension(c) = &e.expr else {
        return None;
    };
    if c.iter_var2.is_some() {
        return None;
    }
    let accu = c.accu_var.as_str();
    let is_accu = |x: &IdedExpr| ident(x) == Some(accu);
    let base = |kind, pred, transform| Comp {
        kind,
        range: &c.iter_range,
        var: c.iter_var.as_str(),
        pred,
        transform,
    };
    let step = &c.loop_step;
    match literal(&c.accu_init) {
        Some(LiteralValue::Boolean(b)) => {
            let name = if *b.inner() {
                operators::LOGICAL_AND
            } else {
                operators::LOGICAL_OR
            };
            let (a, p) = binary(step, name)?;
            if !is_accu(a) {
                return None;
            }
            let kind = if *b.inner() {
                CompKind::All
            } else {
                CompKind::Exists
            };
            Some(base(kind, Some(p), None))
        }
        Some(LiteralValue::Int(_)) => {
            let (_, None, [p, _, _]) = call(step)? else {
                return None;
            };
            if func_name(step) != Some(operators::CONDITIONAL) {
                return None;
            }
            Some(base(CompKind::ExistsOne, Some(p), None))
        }
        _ => {
            if list(&c.accu_init).is_none_or(|l| !l.is_empty()) {
                return None;
            }
            // accu + [t]
            let appended = |x: &'a IdedExpr| -> Option<&'a IdedExpr> {
                let (a, item) = binary(x, operators::ADD)?;
                match (is_accu(a), list(item)) {
                    (true, Some([t])) => Some(t),
                    _ => None,
                }
            };
            if let Some(t) = appended(step) {
                return Some(base(CompKind::Map, None, Some(t)));
            }
            let (_, None, [p, then, other]) = call(step)? else {
                return None;
            };
            if func_name(step) != Some(operators::CONDITIONAL) || !is_accu(other) {
                return None;
            }
            let t = appended(then)?;
            if ident(t) == Some(c.iter_var.as_str()) {
                Some(base(CompKind::Filter, Some(p), None))
            } else {
                Some(base(CompKind::MapFilter, Some(p), Some(t)))
            }
        }
    }
}

/// Whether `e` is the empty list: `[]`, or `map()`/`filter()` of one.
pub(crate) fn is_empty_list(e: &IdedExpr) -> bool {
    if let Some(l) = list(e) {
        return l.is_empty();
    }
    matches!(comprehension(e), Some(c) if c.kind.gives_list() && is_empty_list(c.range))
}

/// The expressions directly below `e`.
fn children(e: &IdedExpr) -> Vec<&IdedExpr> {
    match &e.expr {
        Expr::Call(c) => c
            .target
            .as_deref()
            .into_iter()
            .chain(c.args.iter())
            .collect(),
        Expr::Comprehension(c) => {
            let v: Vec<&IdedExpr> = vec![
                &c.iter_range,
                &c.accu_init,
                &c.loop_cond,
                &c.loop_step,
                &c.result,
            ];
            v
        }
        Expr::List(l) => l.elements.iter().collect(),
        Expr::Map(m) => m
            .entries
            .iter()
            .filter_map(|entry| match &entry.expr {
                cel::common::ast::EntryExpr::MapEntry(me) => Some([&me.key, &me.value]),
                _ => None,
            })
            .flatten()
            .collect(),
        Expr::Struct(s) => s
            .entries
            .iter()
            .filter_map(|entry| match &entry.expr {
                cel::common::ast::EntryExpr::StructField(sf) => Some(&sf.value),
                _ => None,
            })
            .collect(),
        Expr::Select(s) => vec![&s.operand],
        _ => Vec::new(),
    }
}

/// The number of levels of `e`, one for a leaf, counted only up to
/// `limit + 1`: without recursion, and stopping below that depth, so a deep
/// expression is measured in time linear in what is looked at.
pub(crate) fn height_capped(e: &IdedExpr, limit: usize) -> usize {
    let mut max = 0;
    let mut stack = vec![(e, 1usize)];
    while let Some((x, d)) = stack.pop() {
        max = max.max(d);
        if max > limit {
            break;
        }
        for child in children(x) {
            stack.push((child, d + 1));
        }
    }
    max
}

/// Calls `f` on `e` and every expression below it where the name `var`
/// means the same: the body of a comprehension that binds `var` again is
/// skipped, its range kept.
pub(crate) fn walk_unshadowed(e: &IdedExpr, var: &str, f: &mut dyn FnMut(&IdedExpr)) {
    if let Expr::Comprehension(c) = &e.expr {
        if c.iter_var == var || c.accu_var == var || c.iter_var2.as_deref() == Some(var) {
            f(e);
            walk_unshadowed(&c.iter_range, var, f);
            return;
        }
    }
    f(e);
    match &e.expr {
        Expr::Call(c) => {
            if let Some(t) = &c.target {
                walk_unshadowed(t, var, f);
            }
            for a in &c.args {
                walk_unshadowed(a, var, f);
            }
        }
        Expr::Comprehension(c) => {
            for x in [
                &c.iter_range,
                &c.accu_init,
                &c.loop_cond,
                &c.loop_step,
                &c.result,
            ] {
                walk_unshadowed(x, var, f);
            }
        }
        Expr::List(l) => {
            for x in &l.elements {
                walk_unshadowed(x, var, f);
            }
        }
        Expr::Map(m) => {
            for entry in &m.entries {
                if let cel::common::ast::EntryExpr::MapEntry(me) = &entry.expr {
                    walk_unshadowed(&me.key, var, f);
                    walk_unshadowed(&me.value, var, f);
                }
            }
        }
        Expr::Struct(s) => {
            for entry in &s.entries {
                if let cel::common::ast::EntryExpr::StructField(sf) = &entry.expr {
                    walk_unshadowed(&sf.value, var, f);
                }
            }
        }
        Expr::Select(s) => walk_unshadowed(&s.operand, var, f),
        _ => {}
    }
}

/// Calls `f` on `e` and every expression below it.
pub(crate) fn walk(e: &IdedExpr, f: &mut dyn FnMut(&IdedExpr)) {
    f(e);
    match &e.expr {
        Expr::Call(c) => {
            if let Some(t) = &c.target {
                walk(t, f);
            }
            for a in &c.args {
                walk(a, f);
            }
        }
        Expr::Comprehension(c) => {
            for x in [
                &c.iter_range,
                &c.accu_init,
                &c.loop_cond,
                &c.loop_step,
                &c.result,
            ] {
                walk(x, f);
            }
        }
        Expr::List(l) => {
            for x in &l.elements {
                walk(x, f);
            }
        }
        Expr::Map(m) => {
            for entry in &m.entries {
                if let cel::common::ast::EntryExpr::MapEntry(me) = &entry.expr {
                    walk(&me.key, f);
                    walk(&me.value, f);
                }
            }
        }
        Expr::Struct(s) => {
            for entry in &s.entries {
                if let cel::common::ast::EntryExpr::StructField(sf) = &entry.expr {
                    walk(&sf.value, f);
                }
            }
        }
        Expr::Select(s) => walk(&s.operand, f),
        _ => {}
    }
}

/// A copy of `e` with every identifier `name` replaced by `replacement`, and
/// every node of the copy given a fresh id from `next_id`, so that marks on
/// one copy do not apply to another. Comprehensions are copied unchanged
/// (their own variables may shadow `name`); callers refuse them first.
pub(crate) fn substitute_ident(
    e: &IdedExpr,
    name: &str,
    replacement: &IdedExpr,
    next_id: &mut u64,
) -> IdedExpr {
    fn fresh(next_id: &mut u64) -> u64 {
        *next_id += 1;
        *next_id
    }
    fn renumber(e: &IdedExpr, next_id: &mut u64) -> IdedExpr {
        substitute(e, None, next_id)
    }
    fn substitute(e: &IdedExpr, sub: Option<(&str, &IdedExpr)>, next_id: &mut u64) -> IdedExpr {
        use cel::common::ast::{CallExpr, EntryExpr, IdedEntryExpr, ListExpr, MapExpr, SelectExpr};
        let expr = match &e.expr {
            Expr::Ident(n) => match sub {
                Some((name, replacement)) if n == name => return renumber(replacement, next_id),
                _ => e.expr.clone(),
            },
            Expr::Call(c) => Expr::Call(CallExpr {
                func_name: c.func_name.clone(),
                target: c
                    .target
                    .as_ref()
                    .map(|t| Box::new(substitute(t, sub, next_id))),
                args: c.args.iter().map(|a| substitute(a, sub, next_id)).collect(),
            }),
            Expr::Select(s) => Expr::Select(SelectExpr {
                operand: Box::new(substitute(&s.operand, sub, next_id)),
                field: s.field.clone(),
                test: s.test,
            }),
            Expr::List(l) => Expr::List(ListExpr {
                elements: l
                    .elements
                    .iter()
                    .map(|x| substitute(x, sub, next_id))
                    .collect(),
                optional_indices: l.optional_indices.clone(),
            }),
            Expr::Map(m) => Expr::Map(MapExpr {
                entries: m
                    .entries
                    .iter()
                    .map(|entry| IdedEntryExpr {
                        id: fresh(next_id),
                        expr: match &entry.expr {
                            EntryExpr::MapEntry(me) => {
                                let mut me = me.clone();
                                me.key = substitute(&me.key, sub, next_id);
                                me.value = substitute(&me.value, sub, next_id);
                                EntryExpr::MapEntry(me)
                            }
                            other => other.clone(),
                        },
                    })
                    .collect(),
            }),
            other => other.clone(),
        };
        IdedExpr {
            id: fresh(next_id),
            expr,
        }
    }
    substitute(e, Some((name, replacement)), next_id)
}
