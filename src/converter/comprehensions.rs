//! Comprehensions: `all`, `exists`, `exists_one`, `map` and `filter`, as
//! subqueries over the list, or as higher-order functions on Spark.

use cel::IdedExpr;
use cel::common::ast::LiteralValue;
use std::rc::Rc;

use super::SavedBinding;
use super::{Converter, MAX_COMPREHENSION_DEPTH};
use crate::ast::{self, Comp, CompKind, op};
use crate::dialect::R;
use crate::error::Error;

impl Converter {
    /// A comprehension node.
    pub(super) fn visit_comprehension(&mut self, e: &IdedExpr) -> R {
        self.visit_comprehension_as(e, false)
    }

    /// The negation of an `exists()`, where the dialect pushes negation
    /// down (only `exists_as_field_predicate` dialects have a form for it).
    pub(super) fn visit_comprehension_negated(&mut self, e: &IdedExpr) -> R {
        self.visit_comprehension_as(e, true)
    }

    fn visit_comprehension_as(&mut self, e: &IdedExpr, negated: bool) -> R {
        let comp = ast::comprehension(e)
            .ok_or_else(|| Error::UnsupportedExpression("unsupported comprehension".into()))?;
        if self.comprehension_depth >= MAX_COMPREHENSION_DEPTH {
            return Err(Error::LimitExceeded(format!(
                "comprehension nesting depth exceeds limit {MAX_COMPREHENSION_DEPTH}"
            )));
        }
        // The variable is checked where it is bound, read or not, written or
        // not: the dialect's limit for an alias, past which two names alike
        // up to it would become one, and the field-name rules (SPEC.md,
        // "Limits", "Identifier length").
        self.d.validate_iteration_variable(comp.var)?;
        // A negation pushed down puts the comprehension below NOT.
        let top = !negated && self.is_top(e);
        let under_not = self.not_operands.contains(&e.id);
        // An operand of a comparison, not already in parentheses: exists_one()
        // ending in `= 1` is parenthesized there (`active = (... = 1)`).
        let operand = self.relation_operands.contains(&e.id) && !self.whole.contains(&e.id);
        let top_not_operand = self.top_not_operands.contains(&e.id);
        // Over [] the macro is a constant (SPEC.md, "Empty lists").
        if let Some(value) = comp.kind.empty_value() {
            if ast::is_empty_list(comp.range) {
                self.check_folded_names(comp.range)?;
                self.w(if value { "TRUE" } else { "FALSE" });
                return Ok(());
            }
        }
        let d = self.d;
        self.check_list_of_lists(e)?;
        if d.exists_as_field_predicate() {
            if comp.kind != CompKind::Exists {
                return Err(unsupported_comprehension(
                    d.display_name(),
                    &format!("{}() has no form without a subquery", comp.kind.name()),
                ));
            }
            let value = self.value_depth > 0;
            self.comprehension_depth += 1;
            let result = self.write_exists_as_field_predicate(&comp, negated, top, value);
            self.comprehension_depth -= 1;
            return result;
        }
        if negated {
            return Err(unsupported_comprehension(
                d.display_name(),
                "a negated exists()",
            ));
        }
        if d.comprehensions_as_lambdas() {
            self.comprehension_depth += 1;
            let result = self.write_lambda_comprehension(&comp, top, under_not, operand);
            self.comprehension_depth -= 1;
            return result;
        }
        if matches!(
            comp.kind,
            CompKind::ExistsOne | CompKind::Map | CompKind::MapFilter | CompKind::Filter
        ) && !d.supports_subquery_expressions()
        {
            return Err(Error::UnsupportedDialectFeature(format!(
                "{}() needs a subquery used as a value, which {} does not support",
                comp.kind.name(),
                d.display_name()
            )));
        }
        self.comprehension_depth += 1;
        let result = match comp.kind {
            CompKind::All => self.write_exists_or_all(&comp, true, top, under_not, false),
            CompKind::Exists => {
                self.write_exists_or_all(&comp, false, top, under_not, top_not_operand)
            }
            CompKind::ExistsOne => self.write_exists_one(&comp, top, under_not, operand),
            CompKind::Map | CompKind::MapFilter | CompKind::Filter => self.write_map_filter(&comp),
        };
        self.comprehension_depth -= 1;
        result
    }

    /// Binds the iteration variable `var` over `source`. Over a JSON array
    /// whose schema says its elements are objects, each element is a JSON
    /// value; so is each element of any other list held in JSON once the
    /// body reads a field of the variable. Otherwise elements are text.
    fn bind_iter_var(&mut self, var: &str, source: &IdedExpr, body: &[&IdedExpr]) {
        let mut is_jsonb = self.json_object_array_is_jsonb(source);
        let untyped = self.json_list_elements_untyped(source);
        if is_jsonb.is_none()
            && (reads_field_of(var, body) || (untyped && element_read_as_json(var, body)))
        {
            is_jsonb = self.json_array_source(source, false).map(|s| s.is_jsonb);
        }
        // Resolved before the variable is bound: the source may name an
        // outer variable of the same name.
        let element_fields = self
            .object_path_field(source)
            .filter(|f| f.repeated && !f.schema.is_empty())
            .map(|f| f.schema.clone());
        let derived = self.d.comprehension_result_as_derived_table()
            && ast::comprehension(source).is_some_and(|c| c.kind.gives_list());
        // The outer binding of the same name, restored by `unbind_iter_var`.
        self.binding_stack.push(SavedBinding {
            json_element: self.json_element_vars.get(var).copied(),
            fields: self.iter_var_fields.get(var).cloned(),
            derived: self.derived_table_vars.contains(var),
            derived_private: self.derived_private_vars.contains(var),
            dyn_element: self.dyn_element_vars.contains(var),
        });
        *self.comprehension_vars.entry(var.to_string()).or_default() += 1;
        if derived {
            self.derived_table_vars.insert(var.to_string());
        } else {
            self.derived_table_vars.remove(var);
        }
        // A bare column `value` read in the body would be the derived
        // table's own column: it is named `$value` there (SPEC.md, "Columns
        // of a loop source").
        if derived && body.iter().any(|b| self.reads_bare_column(b, &["value"])) {
            self.derived_private_vars.insert(var.to_string());
        } else {
            self.derived_private_vars.remove(var);
        }
        match element_fields {
            Some(fields) => {
                self.iter_var_fields.insert(var.to_string(), fields);
            }
            None => {
                self.iter_var_fields.remove(var);
            }
        }
        match is_jsonb {
            Some(b) => {
                self.json_element_vars.insert(var.to_string(), b);
            }
            None => {
                self.json_element_vars.remove(var);
            }
        }
        if untyped && is_jsonb.is_some() {
            self.dyn_element_vars.insert(var.to_string());
        } else {
            self.dyn_element_vars.remove(var);
        }
    }

    fn unbind_iter_var(&mut self, var: &str) {
        if let Some(n) = self.comprehension_vars.get_mut(var) {
            *n -= 1;
        }
        self.json_element_vars.remove(var);
        self.iter_var_fields.remove(var);
        self.derived_table_vars.remove(var);
        self.derived_private_vars.remove(var);
        self.dyn_element_vars.remove(var);
        // An outer comprehension's variable of the same name is as it was.
        if let Some(saved) = self.binding_stack.pop() {
            let name = var.to_string();
            if let Some(b) = saved.json_element {
                self.json_element_vars.insert(name.clone(), b);
            }
            if let Some(f) = saved.fields {
                self.iter_var_fields.insert(name.clone(), f);
            }
            if saved.derived {
                self.derived_table_vars.insert(name.clone());
            }
            if saved.derived_private {
                self.derived_private_vars.insert(name.clone());
            }
            if saved.dyn_element {
                self.dyn_element_vars.insert(name);
            }
        }
    }

    /// Whether the iteration variable `var` reads the rows of a derived
    /// table of the result of `map()`/`filter()` (MySQL), whose column is
    /// `value`.
    pub(crate) fn is_derived_table_var(&self, var: &str) -> bool {
        self.derived_table_vars.contains(var) && !self.derived_private_vars.contains(var)
    }

    /// For `table.col`, a repeated JSON column whose elements are objects,
    /// whether the column is jsonb.
    fn json_object_array_is_jsonb(&self, source: &IdedExpr) -> Option<bool> {
        let (obj, field) = ast::select(source)?;
        let table = ast::ident(obj)?;
        if self.is_comprehension_var(table) || self.is_json_variable_root(Some(table)) {
            return None;
        }
        let f = self.schema(table)?.find_field(field)?;
        let element = f.element_type.to_ascii_lowercase();
        if !f.is_json || !f.repeated || !(element == "json" || element == "jsonb") {
            return None;
        }
        Some(f.is_jsonb)
    }

    /// The source clause of a comprehension, binding `var`.
    fn write_unnest_source(&mut self, source: &IdedExpr, var: &str) -> R {
        let captured = self.with_var_hidden(var, |c| c.reads_bare_json_each_column(source));
        let saved = std::mem::replace(&mut self.json_each_arg_captured, captured);
        let result = self.write_unnest_source_inner(source, var);
        self.json_each_arg_captured = saved;
        result
    }

    fn write_unnest_source_inner(&mut self, source: &IdedExpr, var: &str) -> R {
        let d = self.d;
        if d.comprehension_result_as_derived_table() {
            if let Some(inner) = ast::comprehension(source).filter(|c| c.kind.gives_list()) {
                return self.write_comprehension_derived_table(&inner, var);
            }
        }
        // The list is read in the scope around the comprehension, where its
        // own variable is not bound (SPEC.md, "JSON lists", "An iteration
        // variable with the name of a variable").
        let json_source =
            self.with_var_hidden(var, |c| c.json_array_source(source, false).is_some());
        if json_source {
            let elements_as_json = self.json_element_vars.contains_key(var);
            let is_jsonb = self.with_var_hidden(var, |c| {
                c.json_array_source(source, false)
                    .is_some_and(|s| s.is_jsonb)
            });
            return d.write_json_array_comprehension_source(
                self,
                &mut |c: &mut Converter, as_json| {
                    c.with_var_hidden(var, |c| {
                        let src = c
                            .json_array_source(source, false)
                            .expect("a list held in JSON");
                        // A list read at a computed index is read as JSON:
                        // MySQL's text of it would be JSON_UNQUOTE of it.
                        let computed = src
                            .parts
                            .iter()
                            .any(|s| matches!(s, crate::path::Step::Computed(_)));
                        c.write_json_array(&src, as_json || computed)
                    })
                },
                var,
                is_jsonb,
                elements_as_json,
            );
        }
        d.write_comprehension_source(
            self,
            &mut |c: &mut Converter| c.with_var_hidden(var, |c| c.visit(source)),
            var,
        )
    }

    /// Runs `f` with the innermost binding of the iteration variable `var`
    /// hidden, as in the scope around its comprehension.
    fn with_var_hidden<T>(&mut self, var: &str, f: impl FnOnce(&mut Self) -> T) -> T {
        let element = self.json_element_vars.remove(var);
        let fields = self.iter_var_fields.remove(var);
        let derived = self.derived_table_vars.remove(var);
        let derived_private = self.derived_private_vars.remove(var);
        let dyn_element = self.dyn_element_vars.remove(var);
        if let Some(n) = self.comprehension_vars.get_mut(var) {
            *n = n.saturating_sub(1);
        }
        let result = f(self);
        *self.comprehension_vars.entry(var.to_string()).or_default() += 1;
        if let Some(b) = element {
            self.json_element_vars.insert(var.to_string(), b);
        }
        if let Some(x) = fields {
            self.iter_var_fields.insert(var.to_string(), x);
        }
        if derived {
            self.derived_table_vars.insert(var.to_string());
        }
        if derived_private {
            self.derived_private_vars.insert(var.to_string());
        }
        if dyn_element {
            self.dyn_element_vars.insert(var.to_string());
        }
        result
    }

    /// Whether `name` is the name of a variable of the environment, compared
    /// without regard to ASCII case, as PostgreSQL folds unquoted names: a
    /// declared variable (`Options::variables`) or a JSON variable. Where no
    /// variable names are declared, the names the expression itself uses
    /// stand for them, and not every field of the schemas, so that the SQL
    /// depends only on the expression and the schemas it reads (SPEC.md,
    /// "Environments", "Variable names"; "JSON lists", "Names that differ
    /// only in case").
    pub(crate) fn names_environment_variable(&self, name: &str) -> bool {
        let same = |v: &str| v.eq_ignore_ascii_case(name);
        if self.opts.json_variables.iter().any(|(n, _)| same(n)) {
            return true;
        }
        if self.opts.variables.is_empty() {
            return self.expression_names.contains(&name.to_ascii_lowercase());
        }
        self.opts.variables.iter().any(|v| same(v))
            || self.opts.column_aliases.iter().any(|(_, c)| same(c))
    }

    /// The result of `map()`/`filter()` as a derived table of its elements:
    /// `(SELECT <element> AS value FROM <source> AS x [WHERE <filter>]) AS var`.
    fn write_comprehension_derived_table(&mut self, inner: &Comp<'_>, var: &str) -> R {
        if self.comprehension_depth >= MAX_COMPREHENSION_DEPTH {
            return Err(Error::LimitExceeded(format!(
                "comprehension nesting depth exceeds limit {MAX_COMPREHENSION_DEPTH}"
            )));
        }
        let d = self.d;
        self.comprehension_depth += 1;
        self.bind_iter_var(inner.var, inner.range, &inner.body());
        self.w("(SELECT ");
        let result = (|| {
            match inner.transform {
                Some(t) => self.visit(t)?,
                None => d.write_comprehension_element(self, inner.var),
            }
            // MySQL, the one dialect with this form, quotes with backticks.
            self.w(if self.derived_private_vars.contains(var) {
                " AS `$value` FROM "
            } else {
                " AS value FROM "
            });
            self.write_unnest_source(inner.range, inner.var)?;
            if let Some(p) = inner.pred {
                self.w(" WHERE ");
                self.visit_condition(p, true)?;
            }
            self.w(") AS ");
            self.w(var);
            Ok(())
        })();
        self.unbind_iter_var(inner.var);
        self.comprehension_depth -= 1;
        result
    }

    /// A list that is NULL where CEL fails, and the guard `<list> IS NOT
    /// NULL` for it: a list read from a JSON key, a repeated JSON column, or
    /// a native list column where the dialect stores NULL lists (SPEC.md,
    /// "NULL list columns").
    pub(super) fn write_null_list_guard(&mut self, source: &IdedExpr) -> Result<bool, Error> {
        if let Some((src, steps)) = self.json_key_list(source) {
            self.w("CASE WHEN ");
            self.write_json_key_list_guard(&src, steps)?;
            self.w(" THEN ");
            return Ok(true);
        }
        if let Some(src) = self.repeated_json_column(source) {
            // On every dialect: a JSON value may be NULL on BigQuery too.
            self.w("CASE WHEN ");
            self.write_json_array(&src, true)?;
            self.w(" IS NOT NULL THEN ");
            return Ok(true);
        }
        if self.is_native_list_column(source) && self.d.list_columns_can_be_null() {
            self.w("CASE WHEN ");
            self.visit(source)?;
            self.w(" IS NOT NULL THEN ");
            return Ok(true);
        }
        // map() or filter() of a list that may be NULL: its subquery gives
        // no rows there, and the guard is T(r) of the list it reads
        // (SPEC.md, "NULL lists in a concatenation").
        if self.is_built_list_over_null_list(source) {
            self.w("CASE WHEN ");
            self.write_list_null_test(source)?;
            self.w(" THEN ");
            return Ok(true);
        }
        Ok(false)
    }

    fn has_null_list_guard(&self, source: &IdedExpr) -> bool {
        self.json_key_list(source).is_some()
            || (self.is_native_list_column(source) && self.d.list_columns_can_be_null())
            || self.repeated_json_column(source).is_some()
            || self.is_built_list_over_null_list(source)
    }

    /// Whether `source` is `map()` or `filter()` of a list with a NULL test.
    fn is_built_list_over_null_list(&self, source: &IdedExpr) -> bool {
        ast::comprehension(source).is_some_and(|c| c.kind.gives_list())
            && self.has_list_null_test(source)
    }

    /// Whether the predicate of `exists()`, `all()` or `exists_one()` is
    /// NULL where CEL fails on an element, so that the comprehension takes
    /// the forms of a list of objects (SPEC.md, "Elements that lack a
    /// field"): it reads a field of an element of a list held in JSON, or,
    /// over a list of scalars, compares the element with a `dyn` value.
    fn predicate_null_where_cel_fails(
        &self,
        source: &IdedExpr,
        var: &str,
        pred: &IdedExpr,
    ) -> bool {
        if reads_field_of(var, &[pred])
            || (self.json_list_elements_untyped(source) && element_read_as_json(var, &[pred]))
        {
            return self.json_array_source(source, false).is_some();
        }
        // Elements that are objects or rows are not values that can be null.
        let scalar_elements = self.json_object_array_is_jsonb(source).is_none()
            && self
                .object_path_field(source)
                .is_none_or(|f| !f.repeated || f.schema.is_empty());
        scalar_elements && self.compares_with_dyn_value(var, pred)
    }

    /// Whether the predicate `pred` of a Spark `filter()` or `exists_one()`
    /// can be NULL where CEL fails (SPEC.md, "Comprehensions on Spark", "A
    /// predicate that can be NULL where CEL fails"). It cannot only where it
    /// is built of boolean literals, `==` and `!=` whose operands are each a
    /// literal, a column or an element (`var`, its own iteration variable,
    /// or that of any comprehension around it), and `!`, `&&` and `||` of
    /// these.
    /// Decided by the form, with an explicit stack; it stops at the first
    /// node of another kind, so no node below a comparison is read.
    fn predicate_can_be_null(&self, var: &str, pred: &IdedExpr) -> bool {
        let operand_ok = |e: &IdedExpr| {
            if ast::literal(e).is_some() {
                return true;
            }
            if ast::has_test(e).is_some() {
                return false;
            }
            if let Some(name) = ast::ident(e) {
                if name == var || self.is_comprehension_var(name) {
                    return true;
                }
            }
            self.is_null_column(e)
        };
        let mut stack = vec![pred];
        while let Some(e) = stack.pop() {
            if matches!(ast::literal(e), Some(LiteralValue::Boolean(_))) {
                continue;
            }
            match ast::call(e) {
                Some((f, None, args))
                    if (f == op::LOGICAL_AND || f == op::LOGICAL_OR || f == op::LOGICAL_NOT) =>
                {
                    stack.extend(args.iter());
                }
                Some((f, None, [a, b]))
                    if (f == op::EQUALS || f == op::NOT_EQUALS)
                        && operand_ok(a)
                        && operand_ok(b) => {}
                _ => return true,
            }
        }
        false
    }

    /// Whether `e` compares `var` with a `dyn` value by `==` or `!=`, outside
    /// any comprehension inside `e` (each of those decides for itself), so
    /// that every node is read once for its nearest comprehension.
    fn compares_with_dyn_value(&self, var: &str, e: &IdedExpr) -> bool {
        use cel::common::ast::Expr;
        match &e.expr {
            Expr::Comprehension(_) => false,
            Expr::Call(c) => {
                if (c.func_name == ast::op::EQUALS || c.func_name == ast::op::NOT_EQUALS)
                    && c.target.is_none()
                    && c.args.len() == 2
                {
                    let (a, b) = (&c.args[0], &c.args[1]);
                    if (ast::ident(a) == Some(var) && self.is_dyn_value(b))
                        || (ast::ident(b) == Some(var) && self.is_dyn_value(a))
                    {
                        return true;
                    }
                }
                c.target
                    .iter()
                    .map(|t| &**t)
                    .chain(c.args.iter())
                    .any(|x| self.compares_with_dyn_value(var, x))
            }
            Expr::Select(s) => self.compares_with_dyn_value(var, &s.operand),
            Expr::List(l) => l
                .elements
                .iter()
                .any(|x| self.compares_with_dyn_value(var, x)),
            _ => false,
        }
    }

    /// `exists()` or `all()` (SPEC.md, "Missing keys and JSON null").
    ///
    /// At the top, `exists()` is `EXISTS (... WHERE p)` and `all()` is `NOT
    /// EXISTS (... WHERE NOT (p))`. Over a list of objects whose predicate
    /// reads a field of the element, `exists()` below the top is `TRUE IN
    /// (SELECT p FROM ...)` and `all()` always `FALSE NOT IN (SELECT p FROM
    /// ...)`: NULL where no element decides and one is NULL. Below the top a
    /// list that may be NULL is guarded with `CASE WHEN <list> IS NOT NULL
    /// THEN ... END`, and the operand of NOT is then parenthesized.
    fn write_exists_or_all(
        &mut self,
        comp: &Comp<'_>,
        is_all: bool,
        top: bool,
        under_not: bool,
        top_not_operand: bool,
    ) -> R {
        let d = self.d;
        let (source, var) = (comp.range, comp.var);
        let pred = comp.pred.expect("exists/all have a predicate");
        let objects = self.predicate_null_where_cel_fails(source, var, pred);
        let any_of = objects && (is_all || !top);
        let guarded = (is_all || !top) && self.has_null_list_guard(source);
        let parens = under_not && (any_of || guarded);
        if parens {
            self.w("(");
        }
        if is_all || !top {
            self.write_null_list_guard(source)?;
        }
        self.bind_iter_var(var, source, &[pred]);
        let result = (|| {
            if any_of {
                // Bare only at the top (all()), under a NOT at the top
                // (exists()), and inside the guard.
                let plain = guarded || if is_all { top } else { top_not_operand };
                let truth_test = !plain && d.any_of_subquery_needs_truth_test();
                if truth_test {
                    self.w("(");
                }
                self.w(if is_all {
                    "FALSE NOT IN (SELECT "
                } else {
                    "TRUE IN (SELECT "
                });
                self.visit_predicate(pred)?;
                self.w(" FROM ");
                self.write_unnest_source(source, var)?;
                self.w(")");
                if truth_test {
                    self.w(") = TRUE");
                }
                Ok(())
            } else if is_all {
                d.write_comprehension_not_exists(self, &mut |c: &mut Converter| {
                    c.write_unnest_source(source, var)?;
                    c.w(" WHERE NOT (");
                    c.visit_condition(pred, false)?;
                    c.w(")");
                    Ok(())
                })
            } else {
                d.write_comprehension_exists(self, &mut |c: &mut Converter| {
                    c.write_unnest_source(source, var)?;
                    c.w(" WHERE ");
                    c.visit_condition(pred, true)
                })
            }
        })();
        self.unbind_iter_var(var);
        result?;
        if guarded {
            self.w(" END");
        }
        if parens {
            self.w(")");
        }
        Ok(())
    }

    /// `exists_one(x, p)` is `(SELECT COUNT(*) FROM ... WHERE p) = 1`. Over a
    /// list of objects whose predicate reads a field of the element:
    /// `(SELECT CASE WHEN COUNT(*) = COUNT(p) THEN COUNT(CASE WHEN p THEN 1
    /// END) = 1 END FROM ...)`, NULL unless `p` is not NULL on every element.
    fn write_exists_one(
        &mut self,
        comp: &Comp<'_>,
        top: bool,
        under_not: bool,
        operand: bool,
    ) -> R {
        let (source, var) = (comp.range, comp.var);
        let pred = comp.pred.expect("exists_one has a predicate");
        let objects = self.predicate_null_where_cel_fails(source, var, pred);
        let guarded = !top && self.has_null_list_guard(source);
        // `(SELECT COUNT(*) ...) = 1` is parenthesized under NOT when guarded,
        // and as an operand of a comparison when not (the guard's CASE ... END
        // is one term).
        let parens = (under_not && guarded) || (operand && !guarded);
        if parens {
            self.w("(");
        }
        if guarded {
            self.write_null_list_guard(source)?;
        }
        self.bind_iter_var(var, source, &[pred]);
        let result = (|| {
            if objects {
                self.w("(SELECT CASE WHEN COUNT(*) = COUNT(");
                self.visit_predicate(pred)?;
                self.w(") THEN COUNT(CASE WHEN ");
                self.visit_predicate(pred)?;
                self.w(" THEN 1 END) = 1 END FROM ");
                self.write_unnest_source(source, var)?;
                self.w(")");
            } else {
                self.w("(SELECT COUNT(*) FROM ");
                self.write_unnest_source(source, var)?;
                self.w(" WHERE ");
                self.visit_condition(pred, true)?;
                self.w(") = 1");
            }
            Ok(())
        })();
        self.unbind_iter_var(var);
        result?;
        if guarded {
            self.w(" END");
        }
        if parens {
            self.w(")");
        }
        Ok(())
    }

    /// `map(x, t)`, `map(x, p, t)` and `filter(x, p)`: `ARRAY(SELECT t FROM
    /// ... [WHERE p])`.
    fn write_map_filter(&mut self, comp: &Comp<'_>) -> R {
        let d = self.d;
        let (source, var) = (comp.range, comp.var);
        self.bind_iter_var(var, source, &comp.body());
        let result = (|| {
            d.write_array_subquery_open(self);
            match comp.transform {
                Some(t) => self.visit(t)?,
                None => d.write_comprehension_element(self, var),
            }
            d.write_array_subquery_expr_close(self);
            self.w(" FROM ");
            self.write_unnest_source(source, var)?;
            if let Some(p) = comp.pred {
                self.w(" WHERE ");
                self.visit_condition(p, true)?;
            }
            self.w(")");
            Ok(())
        })();
        self.unbind_iter_var(var);
        result
    }

    // ---- Higher-order functions (SqlDialect::comprehensions_as_lambdas) ----

    /// A comprehension as a higher-order function (SPEC.md, "Comprehensions
    /// on Spark").
    ///
    /// `exists()` is `exists(L, x -> p)`, with `p` at the top only where the
    /// `exists()` is: away from the top a NULL predicate on an element makes
    /// it NULL, so `x == v` is `x <=> v` there. `all()` is `forall(L, x ->
    /// p)`, `p` never at the top. Both are NULL for a NULL list and take no
    /// list guard. `exists_one()` is `array_size(filter(L, x -> p)) = 1`,
    /// with no list guard either: `array_size()` of a NULL array is NULL
    /// (`size()` would be -1 without ANSI mode). Where its predicate can be
    /// NULL where CEL fails, by the rule of `filter()`, it is `CASE WHEN
    /// forall(L, x -> (p) IS NOT NULL) THEN ... END` wherever it is. `map()`
    /// is `transform(L, x -> e)` (`transform(filter(L, x -> p), x -> e)` with
    /// a filter) and `filter()`
    /// is `filter(L, x -> p)`, each filter `aggregate()` where `p` can be
    /// NULL where CEL fails (`write_spark_filter`).
    fn write_lambda_comprehension(
        &mut self,
        comp: &Comp<'_>,
        top: bool,
        under_not: bool,
        operand: bool,
    ) -> R {
        let (source, var) = (comp.range, comp.var);
        let body = comp.body();
        match comp.kind {
            CompKind::Exists => {
                let pred = comp.pred.expect("exists has a predicate");
                // Away from the top, the element is compared null-safely in
                // the predicate (and only there: not in the receiver).
                self.write_lambda_call_as("exists", source, var, &body, !top, &mut |c| {
                    c.visit_condition(pred, top)
                })
            }
            CompKind::All => {
                let pred = comp.pred.expect("all has a predicate");
                self.write_lambda_call_as("forall", source, var, &body, true, &mut |c| {
                    c.visit_condition(pred, false)
                })
            }
            CompKind::Filter => {
                let pred = comp.pred.expect("filter has a predicate");
                self.write_spark_filter(source, var, &body, pred)
            }
            CompKind::Map | CompKind::MapFilter => {
                let t = comp.transform.expect("map has a transform");
                self.w("transform(");
                match comp.pred {
                    Some(p) => self.write_spark_filter(source, var, &body, p)?,
                    None => self.write_lambda_list(source)?,
                }
                self.write_lambda(source, var, &body, &mut |c| c.visit(t))?;
                self.w(")");
                Ok(())
            }
            CompKind::ExistsOne => {
                let pred = comp.pred.expect("exists_one has a predicate");
                // The count is taken with filter(), so the guard follows the
                // rule of filter() (SPEC.md, "Comprehensions on Spark").
                let objects = self.predicate_null_where_cel_fails(source, var, pred)
                    || self.predicate_can_be_null(var, pred);
                // `array_size(...) = 1` is parenthesized under NOT and as an
                // operand of a comparison.
                let parens = under_not || operand;
                if parens {
                    self.w("(");
                }
                if objects {
                    self.w("CASE WHEN ");
                    self.write_lambda_call("forall", source, var, &body, &mut |c| {
                        c.w("(");
                        c.visit_predicate(pred)?;
                        c.w(") IS NOT NULL");
                        Ok(())
                    })?;
                    self.w(" THEN ");
                }
                self.w("array_size(");
                self.write_lambda_call("filter", source, var, &body, &mut |c| {
                    c.visit_condition(pred, true)
                })?;
                self.w(") = 1");
                if objects {
                    self.w(" END");
                }
                if parens {
                    self.w(")");
                }
                Ok(())
            }
        }
    }

    /// `filter(L, x -> p)` on Spark, for `filter()` and the filter of a
    /// three-argument `map()`; where `p` can be NULL where CEL fails, one
    /// pass of `aggregate()` (SPEC.md, "Comprehensions on Spark").
    fn write_spark_filter(
        &mut self,
        source: &IdedExpr,
        var: &str,
        body: &[&IdedExpr],
        pred: &IdedExpr,
    ) -> R {
        let objects =
            reads_field_of(var, &[pred]) && self.json_array_source(source, false).is_some();
        // filter() drops an element on which the predicate is NULL, where
        // CEL may fail: a predicate that can be NULL where CEL fails (one
        // with a failure test, one that reads a field of a JSON object, or
        // any not built of literals, columns and elements compared by == and
        // !=, and !, && and || of those) is one pass of aggregate(), NULL
        // where the predicate is NULL on any element (SPEC.md,
        // "Comprehensions on Spark", "A predicate that can be NULL where CEL
        // fails"). Whether it has a test is known once it is written, so
        // `filter(L, x -> p)` is written and, where needed, its `L` and `p`
        // are moved into the aggregate(): each is written once, and their
        // parameters, `L`'s before `p`'s, keep their order.
        let start = self.len();
        self.w("filter(");
        self.write_lambda_list(source)?;
        let list_end = self.len();
        let mut pred_start = list_end;
        // Only the tests written in the predicate count, not those
        // of the list it filters.
        let mut pred_tests = 0usize;
        self.write_lambda(source, var, body, &mut |c| {
            pred_start = c.len();
            let before = c.failure_tests;
            let result = c.visit_condition(pred, true);
            pred_tests += c.failure_tests - before;
            result
        })?;
        self.w(")");
        if !objects && pred_tests == 0 && !self.predicate_can_be_null(var, pred) {
            return Ok(());
        }
        let element_type = self.spark_element_type(source);
        let unknown_type = self.spark_element_type_is_unknown(source);
        let accu = self.accumulator_name(source, var, pred);
        let written = self.take_from(start);
        let list = &written["filter(".len()..list_end - start];
        let p = &written[pred_start - start..written.len() - 1];
        self.w("aggregate(");
        self.w(list);
        if unknown_type {
            // An empty array of the type of L, whatever it is, and
            // NULL for a NULL L.
            self.w(", slice(");
            self.w(list);
            self.w(", 1, 0)");
        } else {
            self.w(", CAST(array() AS ARRAY<");
            self.w(element_type);
            self.w(">)");
        }
        self.w(&format!(", ({accu}, {var}) -> CASE "));
        self.w(p);
        self.w(&format!(
            " WHEN TRUE THEN concat({accu}, array({var})) WHEN FALSE THEN {accu} END)"
        ));
        Ok(())
    }

    /// `func(L, var -> body)`.
    fn write_lambda_call(
        &mut self,
        func: &str,
        source: &IdedExpr,
        var: &str,
        body: &[&IdedExpr],
        write_body: &mut dyn FnMut(&mut Converter) -> R,
    ) -> R {
        self.write_lambda_call_as(func, source, var, body, false, write_body)
    }

    /// `func(L, var -> body)`; with `null_safe`, the body is in null-safe
    /// scope (the predicate of an `exists()` away from the top, or of a
    /// `forall()`).
    fn write_lambda_call_as(
        &mut self,
        func: &str,
        source: &IdedExpr,
        var: &str,
        body: &[&IdedExpr],
        null_safe: bool,
        write_body: &mut dyn FnMut(&mut Converter) -> R,
    ) -> R {
        self.w(func);
        self.w("(");
        self.write_lambda_list(source)?;
        self.write_lambda_as(source, var, body, null_safe, write_body)?;
        self.w(")");
        Ok(())
    }

    /// `, var -> body`, with `var` bound over `source` while the body is
    /// written.
    fn write_lambda(
        &mut self,
        source: &IdedExpr,
        var: &str,
        body: &[&IdedExpr],
        write_body: &mut dyn FnMut(&mut Converter) -> R,
    ) -> R {
        self.write_lambda_as(source, var, body, false, write_body)
    }

    /// [`Converter::write_lambda`]; the binding of `var` goes on the lambda
    /// binding stack, marked in null-safe scope with `null_safe` or when the
    /// lambda around it is (see `in_null_safe_scope`).
    fn write_lambda_as(
        &mut self,
        source: &IdedExpr,
        var: &str,
        body: &[&IdedExpr],
        null_safe: bool,
        write_body: &mut dyn FnMut(&mut Converter) -> R,
    ) -> R {
        self.w(", ");
        self.w(var);
        self.w(" -> ");
        self.bind_iter_var(var, source, body);
        // Null-safe scope holds in every lambda inside one that has it.
        let scope = null_safe || self.in_null_safe_scope();
        self.lambda_bindings.push((var.to_string(), scope));
        let result = write_body(self);
        self.lambda_bindings.pop();
        self.unbind_iter_var(var);
        result
    }

    /// The list argument of a higher-order function, as membership reads it.
    /// Written before the variable is bound: it is read in the scope around
    /// the lambda.
    fn write_lambda_list(&mut self, source: &IdedExpr) -> R {
        let d = self.d;
        if let Some(src) = self.json_array_source(source, false) {
            return d.write_json_array_as_list(self, &mut |c: &mut Converter| {
                c.write_json_array(&src, true)
            });
        }
        self.visit(source)
    }

    /// The Spark type of an element of the list `source`, for the start of a
    /// `filter()` written as `aggregate()`: `STRING` for a list of strings
    /// and a list read from JSON as `ARRAY<STRING>`, `BIGINT` for ints,
    /// `DOUBLE`, `BOOLEAN`; `STRING` where nothing says.
    fn spark_element_type(&self, source: &IdedExpr) -> &'static str {
        if let Some(t) = self.json_number_list_type(source) {
            return if t == "int" || t == "uint" {
                "BIGINT"
            } else {
                "DOUBLE"
            };
        }
        if self.json_array_source(source, false).is_some() {
            return "STRING";
        }
        let mut e = source;
        loop {
            match ast::comprehension(e) {
                Some(c) if c.kind == CompKind::Filter => e = c.range,
                _ => break,
            }
        }
        if let Some(elements) = ast::list(e) {
            return match elements.first().and_then(ast::literal) {
                Some(LiteralValue::Int(_) | LiteralValue::UInt(_)) => "BIGINT",
                Some(LiteralValue::Double(_)) => "DOUBLE",
                Some(LiteralValue::Boolean(_)) => "BOOLEAN",
                _ => "STRING",
            };
        }
        let field = match ast::ident(e) {
            Some(name) => self.find_any_field(name),
            None => self.object_path_field(e),
        };
        let Some(field) = field.filter(|f| f.repeated) else {
            return "STRING";
        };
        let t = field.element_type.trim().to_ascii_lowercase();
        match t.as_str() {
            "int" | "uint" | "bigint" | "integer" | "long" | "int64" | "smallint" => "BIGINT",
            "double" | "float" | "real" | "float64" | "double precision" => "DOUBLE",
            "bool" | "boolean" => "BOOLEAN",
            _ => "STRING",
        }
    }

    /// Whether nothing says what the elements of the list `source` are, for
    /// the start of a `filter()` written as `aggregate()`: a `dyn` variable,
    /// a `dyn` list under a JSON column, or a repeated JSON column with no
    /// element type (SPEC.md, "Comprehensions on Spark", "The start value
    /// when `T` is not known").
    fn spark_element_type_is_unknown(&self, source: &IdedExpr) -> bool {
        if self.json_array_source(source, false).is_none() {
            return false;
        }
        match self.json_list_element_type(source).as_deref() {
            None => true,
            Some("dyn") => {
                // A repeated JSON column of objects says what they are.
                let objects = self.repeated_json_column(source).is_some()
                    && ast::select(source)
                        .and_then(|(obj, field)| self.schema(ast::ident(obj)?)?.find_field(field))
                        .is_some_and(|f| {
                            matches!(
                                f.element_type.trim().to_ascii_lowercase().as_str(),
                                "json" | "jsonb" | "nested"
                            )
                        });
                !objects
            }
            Some(_) => false,
        }
    }

    /// The name of the accumulator of a `filter()` written as `aggregate()`:
    /// `__result__`, or the first of `__result_1__`, `__result_2__`, ... that
    /// is not the iteration variable, an identifier `source` or `pred`
    /// references (as the column it is written as, a field of a row), or the
    /// variable of an enclosing comprehension, compared without regard to
    /// ASCII case, as Spark resolves names. A name bound by a comprehension
    /// inside them is not taken (SPEC.md, "Comprehensions on Spark", "The
    /// name of the accumulator").
    fn accumulator_name(&self, source: &IdedExpr, var: &str, pred: &IdedExpr) -> String {
        let candidate = |n: usize| {
            if n == 0 {
                "__result__".to_string()
            } else {
                format!("__result_{n}__")
            }
        };
        let has_names = self.has_accumulator_like_name(source)
            || self.has_accumulator_like_name(pred)
            || is_accumulator_like(var)
            || self
                .comprehension_vars
                .iter()
                .any(|(name, &n)| n > 0 && is_accumulator_like(name));
        if !has_names {
            return candidate(0);
        }
        let mut taken = std::collections::HashSet::new();
        taken.insert(var.to_ascii_lowercase());
        for (name, &n) in &self.comprehension_vars {
            if n > 0 {
                taken.insert(name.to_ascii_lowercase());
            }
        }
        for e in [source, pred] {
            taken.extend(
                self.accumulator_like_names(e)
                    .iter()
                    .map(|(n, _)| n.clone()),
            );
        }
        (0..)
            .map(candidate)
            .find(|name| !taken.contains(name))
            .expect("a free name")
    }

    /// The column an identifier is written as: its alias, or itself.
    fn column_of<'a>(&'a self, name: &'a str) -> &'a str {
        self.opts
            .column_aliases
            .iter()
            .find(|(n, _)| n == name)
            .map_or(name, |(_, column)| column.as_str())
    }

    /// Whether `e`, or a node below it, has an identifier (or the column it
    /// is written as), a field or an iteration variable of the form of an
    /// accumulator name; memoized by node, so that asking at every level of
    /// nested `filter()`s stays linear.
    fn has_accumulator_like_name(&self, e: &IdedExpr) -> bool {
        if let Some(&found) = self.accumulator_name_memo.borrow().get(&e.id) {
            return found;
        }
        use cel::common::ast::Expr;
        let found = match &e.expr {
            Expr::Ident(name) => {
                is_accumulator_like(name) || is_accumulator_like(self.column_of(name))
            }
            Expr::Select(s) => {
                is_accumulator_like(&s.field) || self.has_accumulator_like_name(&s.operand)
            }
            Expr::Comprehension(c) => {
                is_accumulator_like(&c.iter_var)
                    || c.iter_var2.as_deref().is_some_and(is_accumulator_like)
                    || [
                        &c.iter_range,
                        &c.accu_init,
                        &c.loop_cond,
                        &c.loop_step,
                        &c.result,
                    ]
                    .into_iter()
                    .any(|x| self.has_accumulator_like_name(x))
            }
            _ => expr_children(e)
                .into_iter()
                .any(|x| self.has_accumulator_like_name(x)),
        };
        self.accumulator_name_memo.borrow_mut().insert(e.id, found);
        found
    }

    /// The names of the form of an accumulator name that `e` references
    /// free: identifiers not bound by a comprehension inside `e` (CEL's
    /// scoping, by exact name), as the columns they are written as, and
    /// fields. Each is the SQL name in lower case, with the CEL identifier
    /// it comes from (`None` for a field). Memoized by node, and a subtree
    /// with no such name is passed over, so that naming the accumulator at
    /// every level of nested `filter()`s stays linear; a node with one child
    /// that has names shares that child's list.
    fn accumulator_like_names(&self, e: &IdedExpr) -> AccumulatorNames {
        if !self.has_accumulator_like_name(e) {
            return Rc::default();
        }
        if let Some(found) = self.accumulator_names_memo.borrow().get(&e.id) {
            return Rc::clone(found);
        }
        use cel::common::ast::Expr;
        let found: AccumulatorNames = match &e.expr {
            Expr::Ident(name) => {
                let column = self.column_of(name);
                if is_accumulator_like(column) {
                    Rc::new(vec![(column.to_ascii_lowercase(), Some(name.clone()))])
                } else {
                    Rc::default()
                }
            }
            Expr::Select(s) => {
                let operand = self.accumulator_like_names(&s.operand);
                if is_accumulator_like(&s.field) {
                    union(Rc::new(vec![(s.field.to_ascii_lowercase(), None)]), operand)
                } else {
                    operand
                }
            }
            Expr::Comprehension(c) => {
                let mut body: AccumulatorNames = Rc::default();
                for x in [&c.loop_cond, &c.loop_step, &c.result] {
                    body = union(body, self.accumulator_like_names(x));
                }
                let binds = |n: &str| {
                    n == c.iter_var || n == c.accu_var || c.iter_var2.as_deref() == Some(n)
                };
                if body
                    .iter()
                    .any(|(_, ident)| ident.as_deref().is_some_and(binds))
                {
                    body = Rc::new(
                        body.iter()
                            .filter(|(_, ident)| !ident.as_deref().is_some_and(binds))
                            .cloned()
                            .collect(),
                    );
                }
                let outer = union(
                    self.accumulator_like_names(&c.iter_range),
                    self.accumulator_like_names(&c.accu_init),
                );
                union(outer, body)
            }
            _ => expr_children(e).into_iter().fold(Rc::default(), |acc, x| {
                union(acc, self.accumulator_like_names(x))
            }),
        };
        self.accumulator_names_memo
            .borrow_mut()
            .insert(e.id, Rc::clone(&found));
        found
    }

    /// Whether `e` is `map()` or `filter()` written as a higher-order
    /// function, whose `size()` is the size of the array.
    pub(super) fn is_lambda_comprehension_result(&self, e: &IdedExpr) -> bool {
        self.d.comprehensions_as_lambdas()
            && ast::comprehension(e).is_some_and(|c| c.kind.gives_list())
    }

    // ---- exists() without a subquery (SqlDialect::exists_as_field_predicate) ----

    /// `exists()` as a predicate on the list itself (SPEC.md, "OpenSearch",
    /// "Comprehensions"):
    ///
    /// - over a list literal, the `OR` of the predicate with each element in
    ///   place of the variable, in parentheses;
    /// - over a list of scalars (a column or a list in JSON), one comparison
    ///   of the element with a constant: that comparison on the list, the
    ///   list on the left; `NOT` before it when `negated`;
    /// - over a list of objects, one comparison of a field of the element
    ///   with a constant, on [`SqlDialect::write_nested_field`].
    ///
    /// Anything else is refused, as is an `exists()` over a field used as a
    /// `value` (SPEC.md, "Conditionals").
    ///
    /// [`SqlDialect::write_nested_field`]: crate::dialect::SqlDialect::write_nested_field
    fn write_exists_as_field_predicate(
        &mut self,
        comp: &Comp<'_>,
        negated: bool,
        top: bool,
        value: bool,
    ) -> R {
        let d = self.d;
        let name = d.display_name();
        let (src, var) = (comp.range, comp.var);
        let pred = comp.pred.ok_or_else(|| {
            Error::InvalidArguments("exists() requires exactly 2 arguments".into())
        })?;
        if let Some(elements) = ast::list(src) {
            if negated {
                return Err(unsupported_comprehension(
                    name,
                    "a negated exists() over a list literal",
                ));
            }
            return self.write_exists_over_literal_list(elements, var, pred, top);
        }
        if value {
            return Err(unsupported_comprehension(
                name,
                "exists() over a list held in a field, used as a value",
            ));
        }
        if negated && self.is_native_list_column(src) {
            // A NULL list and an empty one both have no values, and the
            // must_not of NOT selects both (SPEC.md, "NULL list columns").
            return Err(unsupported_comprehension(
                name,
                "a negated exists() over a list column",
            ));
        }
        if negated && self.repeated_json_column(src).is_some() {
            return Err(unsupported_comprehension(
                name,
                "a negated exists() over a repeated JSON field",
            ));
        }
        if negated && self.json_key_list(src).is_some() {
            return Err(unsupported_comprehension(
                name,
                "a negated exists() over a list read from a JSON key",
            ));
        }
        let comparison = self.element_comparison(var, pred);
        let Some((sql_op, keys, constant)) = comparison.filter(|_| self.is_field_path(src)) else {
            return Err(unsupported_comprehension(
                name,
                "exists() other than one comparison of the element, or of a field of it, with a constant over a field",
            ));
        };
        let kind = self.list_element_kind(src);
        // A list held in JSON compared with a number is a JSON number.
        let as_number =
            ast::is_numeric_literal(constant) && self.json_array_source(src, false).is_some();
        // An element of a list whose type says nothing of it, compared with
        // a number: no test of its JSON type (SPEC.md, "JSON key chains",
        // "Loop elements compared with a value").
        if as_number && keys.is_empty() && self.json_list_elements_untyped(src) {
            return Err(unsupported_comprehension(
                name,
                "exists() comparing an element of a JSON list whose type is not declared with a number",
            ));
        }

        let mut write_field: Box<dyn FnMut(&mut Converter) -> R> = if keys.is_empty() {
            if !matches!(kind, None | Some(ElementKind::Scalar)) {
                return Err(unsupported_comprehension(
                    name,
                    "exists() comparing an object element as a whole",
                ));
            }
            if negated {
                self.w("NOT ");
            }
            Box::new(move |c: &mut Converter| c.visit(src))
        } else {
            if !matches!(kind, None | Some(ElementKind::Object)) || negated {
                return Err(unsupported_comprehension(
                    name,
                    if negated {
                        "exists() over a list of objects"
                    } else {
                        "exists() reading a field of a scalar element"
                    },
                ));
            }
            for key in &keys {
                d.validate_field_name(key)?;
            }
            let path = format!(".{}", keys.join("."));
            Box::new(move |c: &mut Converter| {
                d.write_nested_field(
                    c,
                    &mut |c: &mut Converter| {
                        c.visit(src)?;
                        c.w(&path);
                        Ok(())
                    },
                    &mut |c: &mut Converter| c.visit(src),
                )
            })
        };
        if as_number {
            d.write_json_number(self, &mut *write_field)?;
        } else {
            write_field(self)?;
        }
        self.w(" ");
        self.w(super::sql_comparison(sql_op).expect("a comparison"));
        self.w(" ");
        self.visit(constant)
    }

    fn write_exists_over_literal_list(
        &mut self,
        elements: &[IdedExpr],
        var: &str,
        pred: &IdedExpr,
        top: bool,
    ) -> R {
        let name = self.d.display_name();
        if elements.is_empty() {
            return Err(unsupported_comprehension(
                name,
                "exists() over an empty list",
            ));
        }
        if contains_comprehension(pred) {
            return Err(unsupported_comprehension(
                name,
                "a comprehension inside another",
            ));
        }
        self.w("(");
        for (i, element) in elements.iter().enumerate() {
            if i > 0 {
                self.w(" OR ");
            }
            let each = ast::substitute_ident(pred, var, element, &mut self.synthetic_id);
            // Operands of OR: at the top if the exists() is.
            if top {
                self.mark_top(&each);
            }
            self.visit_predicate(&each)?;
        }
        self.w(")");
        Ok(())
    }

    /// For a predicate that is one comparison (`== < <= > >=`) of the
    /// element `var` (no keys) or of a field path of it (the keys) with a
    /// string or number literal: the operator with the element on the left,
    /// the keys and the literal.
    fn element_comparison<'e>(
        &self,
        var: &str,
        pred: &'e IdedExpr,
    ) -> Option<(&'static str, Vec<String>, &'e IdedExpr)> {
        let (f, None, [lhs, rhs]) = ast::call(pred)? else {
            return None;
        };
        let op = mirrored(f)?;
        let same = mirrored(op).expect("mirrored twice");
        for (elem, constant, op) in [(lhs, rhs, same), (rhs, lhs, op)] {
            if let Some(keys) = element_keys(elem, var) {
                if is_scalar_literal(constant) {
                    return Some((op, keys, constant));
                }
            }
        }
        None
    }

    /// An identifier, or a chain of field accesses on one, that is not an
    /// iteration variable.
    fn is_field_path(&self, e: &IdedExpr) -> bool {
        let mut node = e;
        while let Some((operand, _)) = ast::select(node) {
            node = operand;
        }
        ast::ident(node).is_some_and(|n| !self.is_comprehension_var(n))
    }

    /// What the schema says the elements of the list `e` are; `None` where
    /// nothing says (a list in JSON, an undeclared name).
    fn list_element_kind(&self, e: &IdedExpr) -> Option<ElementKind> {
        let found = if let Some(name) = ast::ident(e) {
            self.find_any_field(name)
        } else if let Some((obj, field)) = ast::select(e) {
            self.object_path_field(e).or_else(|| {
                let table = ast::ident(obj)?;
                self.schema(table)?.find_field(field)
            })
        } else {
            None
        }?;
        let element = found.element_type.trim().to_ascii_lowercase();
        if matches!(element.as_str(), "json" | "jsonb" | "nested") || !found.schema.is_empty() {
            return Some(if found.repeated {
                ElementKind::Object
            } else {
                ElementKind::NotList
            });
        }
        if found.is_json || found.is_jsonb {
            return (found.repeated && !element.is_empty()).then_some(ElementKind::Scalar);
        }
        Some(ElementKind::Scalar)
    }
}

fn unsupported_comprehension(dialect: &str, what: &str) -> Error {
    Error::UnsupportedDialectFeature(format!(
        "this comprehension is not supported by {dialect}: {what} is not supported"
    ))
}

/// What a schema says the elements of a list are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ElementKind {
    /// A repeated field whose elements have fields.
    Object,
    /// A list of scalars: a field that is not JSON, or a JSON list with a
    /// scalar element type.
    Scalar,
    /// A field with fields that is not repeated: no list.
    NotList,
}

/// The operator of `a op b` written as `b op' a`.
fn mirrored(op: &str) -> Option<&'static str> {
    Some(match op {
        ast::op::EQUALS => ast::op::EQUALS,
        ast::op::LESS => ast::op::GREATER,
        ast::op::GREATER => ast::op::LESS,
        ast::op::LESS_EQUALS => ast::op::GREATER_EQUALS,
        ast::op::GREATER_EQUALS => ast::op::LESS_EQUALS,
        _ => return None,
    })
}

/// `[]` for the variable `var` itself, its field names for `var.a.b`,
/// `None` for anything else.
fn element_keys(e: &IdedExpr, var: &str) -> Option<Vec<String>> {
    let mut keys = Vec::new();
    let mut node = e;
    while let Some((operand, field)) = ast::select(node) {
        keys.push(field.to_string());
        node = operand;
    }
    if ast::ident(node) != Some(var) {
        return None;
    }
    keys.reverse();
    Some(keys)
}

/// A string or number literal.
fn is_scalar_literal(e: &IdedExpr) -> bool {
    ast::string_literal(e).is_some() || ast::is_numeric_literal(e)
}

/// Whether a comprehension appears anywhere in `e`.
fn contains_comprehension(e: &IdedExpr) -> bool {
    let mut found = false;
    ast::walk(e, &mut |x| {
        if matches!(x.expr, cel::common::ast::Expr::Comprehension(_)) {
            found = true;
        }
    });
    found
}

/// Whether `body` reads a field of `var`: `var.f` or `var["f"]`, `has(var.f)`,
/// or tests membership in `var` itself, `"q" in var`;
/// included.
fn reads_field_of(var: &str, body: &[&IdedExpr]) -> bool {
    let mut found = false;
    for e in body {
        ast::walk_unshadowed(e, var, &mut |x| {
            // A field of the variable, or membership in the variable itself
            // (`"q" in r`), which tests its keys or its elements as JSON.
            let obj = match &x.expr {
                cel::common::ast::Expr::Select(s) => Some(&*s.operand),
                _ => match ast::binary(x, op::INDEX) {
                    Some((obj, key)) if ast::string_literal(key).is_some() => Some(obj),
                    _ => ast::binary(x, op::IN).map(|(_, rhs)| rhs),
                },
            };
            if obj.and_then(ast::ident) == Some(var) {
                found = true;
            }
        });
    }
    found
}

/// Whether an element of a list whose type says nothing of its elements is
/// read as JSON for what the body does with it: compared with a number, a
/// boolean or null, ordered, or indexed, or not read at all (SPEC.md, "JSON
/// key chains", "Loop elements compared with a value").
fn element_read_as_json(var: &str, body: &[&IdedExpr]) -> bool {
    let is_var = |e: &IdedExpr| ast::ident(e) == Some(var);
    let mut read = false;
    let mut found = false;
    for e in body {
        ast::walk_unshadowed(e, var, &mut |x| {
            if is_var(x) {
                read = true;
            }
            let Some((f, None, [l, r])) = ast::call(x) else {
                return;
            };
            let (l_var, r_var) = (is_var(l), is_var(r));
            if !(l_var || r_var) {
                return;
            }
            let other = if l_var { r } else { l };
            found |= match f {
                op::EQUALS | op::NOT_EQUALS => {
                    ast::is_numeric_literal(other)
                        || ast::bool_literal(other).is_some()
                        || ast::is_null_literal(other)
                }
                op::LESS | op::LESS_EQUALS | op::GREATER | op::GREATER_EQUALS => true,
                op::INDEX => l_var && ast::string_literal(r).is_none(),
                _ => false,
            };
        });
    }
    found || !read
}

/// Whether `name` has the form of a Spark `filter()` accumulator name:
/// `__result__` or `__result_<n>__`.
fn is_accumulator_like(name: &str) -> bool {
    // Compared without regard to ASCII case, as Spark resolves names.
    let name = name.to_ascii_lowercase();
    name.strip_prefix("__result")
        .and_then(|rest| rest.strip_suffix("__"))
        .is_some_and(|mid| {
            mid.is_empty()
                || mid
                    .strip_prefix('_')
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// Names of the form of an accumulator name that a node references: the
/// SQL name in lower case, and the CEL identifier it comes from (`None` for
/// a field).
pub(super) type AccumulatorNames = Rc<Vec<(String, Option<String>)>>;

/// `a` and `b` together; one of them, shared, where the other is empty.
fn union(a: AccumulatorNames, b: AccumulatorNames) -> AccumulatorNames {
    if b.is_empty() {
        return a;
    }
    if a.is_empty() {
        return b;
    }
    let mut v = Vec::with_capacity(a.len() + b.len());
    v.extend(a.iter().cloned());
    v.extend(b.iter().filter(|x| !a.contains(x)).cloned());
    Rc::new(v)
}

/// The children of a call, a list, a map or a struct (map keys and values,
/// and struct field values, are written into the SQL too: Spark's
/// `struct(...)`).
fn expr_children(e: &IdedExpr) -> Vec<&IdedExpr> {
    use cel::common::ast::{EntryExpr, Expr};
    let mut out: Vec<&IdedExpr> = Vec::new();
    let entries = match &e.expr {
        Expr::Call(c) => {
            out.extend(c.target.as_deref());
            out.extend(c.args.iter());
            return out;
        }
        Expr::List(l) => {
            out.extend(l.elements.iter());
            return out;
        }
        Expr::Map(m) => &m.entries,
        Expr::Struct(st) => &st.entries,
        _ => return out,
    };
    for entry in entries {
        match &entry.expr {
            EntryExpr::MapEntry(me) => {
                out.push(&me.key);
                out.push(&me.value);
            }
            EntryExpr::StructField(sf) => out.push(&sf.value),
        }
    }
    out
}
