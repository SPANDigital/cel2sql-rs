//! Comprehensions: `all`, `exists`, `exists_one`, `map` and `filter`, as
//! subqueries over the list.

use cel::IdedExpr;

use super::{Converter, MAX_COMPREHENSION_DEPTH};
use crate::ast::{self, Comp, CompKind};
use crate::dialect::R;
use crate::error::Error;

impl Converter {
    /// A comprehension node.
    pub(super) fn visit_comprehension(&mut self, e: &IdedExpr) -> R {
        let comp = ast::comprehension(e)
            .ok_or_else(|| Error::UnsupportedExpression("unsupported comprehension".into()))?;
        if self.comprehension_depth >= MAX_COMPREHENSION_DEPTH {
            return Err(Error::LimitExceeded(format!(
                "comprehension nesting depth exceeds limit {MAX_COMPREHENSION_DEPTH}"
            )));
        }
        let top = self.is_top(e);
        let under_not = self.not_operands.contains(&e.id);
        let top_not_operand = self.top_not_operands.contains(&e.id);
        // Over [] the macro is a constant (SPEC.md, "Empty lists").
        if let Some(value) = comp.kind.empty_value() {
            if ast::is_empty_list(comp.range) {
                self.w(if value { "TRUE" } else { "FALSE" });
                return Ok(());
            }
        }
        let d = self.d;
        if d.exists_as_field_predicate() {
            return Err(Error::UnsupportedDialectFeature(format!(
                "{}() without a subquery is not implemented for {}",
                comp.kind.name(),
                d.display_name()
            )));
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
            CompKind::ExistsOne => self.write_exists_one(&comp, top, under_not),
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
        if is_jsonb.is_none() && reads_field_of(var, body) {
            is_jsonb = self.json_array_source(source, false).map(|s| s.is_jsonb);
        }
        // Resolved before the variable is bound: the source may name an
        // outer variable of the same name.
        let element_fields = self
            .object_path_field(source)
            .filter(|f| f.repeated && !f.schema.is_empty())
            .map(|f| f.schema.clone());
        *self.comprehension_vars.entry(var.to_string()).or_default() += 1;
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
    }

    fn unbind_iter_var(&mut self, var: &str) {
        if let Some(n) = self.comprehension_vars.get_mut(var) {
            *n -= 1;
        }
        self.json_element_vars.remove(var);
        self.iter_var_fields.remove(var);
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
        let d = self.d;
        if d.comprehension_result_as_derived_table() {
            if let Some(inner) = ast::comprehension(source).filter(|c| c.kind.gives_list()) {
                return self.write_comprehension_derived_table(&inner, var);
            }
        }
        if let Some(src) = self.json_array_source(source, false) {
            let elements_as_json = self.json_element_vars.contains_key(var);
            let is_jsonb = src.is_jsonb;
            return d.write_json_array_comprehension_source(
                self,
                &mut |c: &mut Converter, as_json| c.write_json_array(&src, as_json),
                var,
                is_jsonb,
                elements_as_json,
            );
        }
        d.write_comprehension_source(self, &mut |c: &mut Converter| c.visit(source), var)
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
            self.w(" AS value FROM ");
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
    /// NULL` for it: a list read from a JSON key, or a native list column
    /// where the dialect stores NULL lists.
    fn write_null_list_guard(&mut self, source: &IdedExpr) -> Result<bool, Error> {
        if let Some((src, steps)) = self.json_key_list(source) {
            self.w("CASE WHEN ");
            self.write_json_key_list_guard(&src, steps)?;
            self.w(" THEN ");
            return Ok(true);
        }
        if self.is_native_list_column(source) && self.d.list_columns_can_be_null() {
            self.w("CASE WHEN ");
            self.visit(source)?;
            self.w(" IS NOT NULL THEN ");
            return Ok(true);
        }
        Ok(false)
    }

    fn has_null_list_guard(&self, source: &IdedExpr) -> bool {
        self.json_key_list(source).is_some()
            || (self.is_native_list_column(source) && self.d.list_columns_can_be_null())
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
        let objects =
            reads_field_of(var, &[pred]) && self.json_array_source(source, false).is_some();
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
    fn write_exists_one(&mut self, comp: &Comp<'_>, top: bool, under_not: bool) -> R {
        let (source, var) = (comp.range, comp.var);
        let pred = comp.pred.expect("exists_one has a predicate");
        let objects =
            reads_field_of(var, &[pred]) && self.json_array_source(source, false).is_some();
        let guarded = !top && self.has_null_list_guard(source);
        let parens = under_not && guarded;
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
}

/// Whether `body` reads a field of `var`: `var.f` or `var["f"]`, `has(var.f)`
/// included.
fn reads_field_of(var: &str, body: &[&IdedExpr]) -> bool {
    let mut found = false;
    for e in body {
        ast::walk(e, &mut |x| {
            let obj = match &x.expr {
                cel::common::ast::Expr::Select(s) => Some(&*s.operand),
                _ => match ast::binary(x, ast::op::INDEX) {
                    Some((obj, key)) if ast::string_literal(key).is_some() => Some(obj),
                    _ => None,
                },
            };
            if obj.and_then(ast::ident) == Some(var) {
                found = true;
            }
        });
    }
    found
}
