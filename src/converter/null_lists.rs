//! NULL lists in a concatenation (conformance SPEC.md, "NULL lists in a
//! concatenation").
//!
//! CEL fails on `a + b` where either list is `null`, and on `map()` or
//! `filter()` of a `null` list; but PostgreSQL's `||` takes a NULL array as
//! an empty one, and the subquery of `map()` or `filter()` over a NULL list
//! gives an empty list on most dialects. The NULL test `T(l)` of a list is a
//! condition that is TRUE where `l` is not NULL in CEL, and NULL or FALSE
//! where it is:
//!
//! - a literal list: none;
//! - a list column, a repeated field of a row-typed variable, a list read
//!   from a JSON key, a split: `<l> IS NOT NULL`, `l` written as a
//!   comprehension reads it; none for a native list column where list
//!   columns are never NULL (BigQuery);
//! - `map()` or `filter()` of `r`: `T(r)`;
//! - `a + b`: `T(a) AND T(b)`, leaving out an operand with none;
//! - `c ? a : b`: `c IS NOT NULL` when neither branch has a test, otherwise
//!   `CASE c WHEN TRUE THEN T(a) WHEN FALSE THEN T(b) END`, `TRUE` for a
//!   branch that has none.
//!
//! Whether a list has a test is memoized by node, so that asking at every
//! level of a nested list stays linear.

use cel::IdedExpr;

use super::Converter;
use crate::ast::{self, op};
use crate::dialect::{F, R};
use crate::error::Error;

impl Converter {
    /// `l` without the empty literal operands of its concatenations: `l +
    /// []` and `[] + l` are `l` (SPEC.md, "NULL lists in a concatenation").
    pub(super) fn skip_empty_concat<'e>(&self, e: &'e IdedExpr) -> &'e IdedExpr {
        let mut cur = e;
        while let Some((l, r)) = ast::binary(cur, op::ADD) {
            if !self.is_array_expression(cur) {
                break;
            }
            if ast::is_empty_list(r) {
                cur = l;
            } else if ast::is_empty_list(l) {
                cur = r;
            } else {
                break;
            }
        }
        cur
    }

    /// [`Converter::skip_empty_concat`], where the operands left out are not
    /// written: the iteration variables of each are checked first, as if it
    /// were written (SPEC.md, "Empty lists", "Names come first").
    pub(super) fn skip_empty_concat_checked<'e>(
        &self,
        e: &'e IdedExpr,
    ) -> Result<&'e IdedExpr, Error> {
        let mut cur = e;
        while let Some((l, r)) = ast::binary(cur, op::ADD) {
            if !self.is_array_expression(cur) {
                break;
            }
            if ast::is_empty_list(r) {
                self.check_folded_names(r)?;
                cur = l;
            } else if ast::is_empty_list(l) {
                self.check_folded_names(l)?;
                cur = r;
            } else {
                break;
            }
        }
        Ok(cur)
    }

    /// Checks the iteration variables of an expression written as a
    /// constant without being visited: a comprehension over an empty literal
    /// list, `map()`/`filter()` of one, the chain of `map()`/`filter()` down
    /// to the `[]`, and the list of `x in L` (SPEC.md, "Empty lists", "Names
    /// come first"). The names are checked as where the comprehensions bind
    /// them, so whether an expression converts does not depend on whether
    /// its list is empty. A loop down the chain, each node once.
    pub(super) fn check_folded_names(&self, e: &IdedExpr) -> R {
        let mut cur = ast::binary(e, op::IN).map_or(e, |(_, list)| list);
        while let Some(comp) = ast::comprehension(cur) {
            self.d.validate_iteration_variable(comp.var)?;
            cur = comp.range;
        }
        Ok(())
    }

    /// Whether the list `l` has a NULL test.
    pub(super) fn has_list_null_test(&self, l: &IdedExpr) -> bool {
        let key = (l.id, self.comprehension_vars.len());
        if let Some(&found) = self.list_null_memo.borrow().get(&key) {
            return found;
        }
        let found = self.compute_list_null_test(l);
        self.list_null_memo.borrow_mut().insert(key, found);
        found
    }

    fn compute_list_null_test(&self, l: &IdedExpr) -> bool {
        if ast::list(l).is_some() {
            return false;
        }
        if let Some(comp) = ast::comprehension(l) {
            return comp.kind.gives_list() && self.has_list_null_test(comp.range);
        }
        if let Some((l, r)) = ast::binary(l, op::ADD) {
            return self.has_list_null_test(l) || self.has_list_null_test(r);
        }
        if let Some((op::CONDITIONAL, None, [_, _, _])) = ast::call(l) {
            return true;
        }
        if matches!(ast::method(l), Some(("split", _, _))) {
            return true;
        }
        if self.json_key_list(l).is_some() || self.repeated_json_column(l).is_some() {
            return true;
        }
        self.is_native_list_column(l) && self.d.list_columns_can_be_null()
    }

    /// Writes `T(l)` of a list `l` that [`Converter::has_list_null_test`].
    /// A concatenation or a conditional counts one level toward the depth
    /// limit, as visiting it would.
    pub(super) fn write_list_null_test(&mut self, l: &IdedExpr) -> R {
        if let Some(comp) = ast::comprehension(l) {
            return self.write_list_null_test(comp.range);
        }
        if let Some((a, b)) = ast::binary(l, op::ADD) {
            return self.deeper(|c| {
                let (a_test, b_test) = (c.has_list_null_test(a), c.has_list_null_test(b));
                if a_test {
                    c.write_list_null_test(a)?;
                }
                if a_test && b_test {
                    c.w(" AND ");
                }
                if b_test {
                    c.write_list_null_test(b)?;
                }
                Ok(())
            });
        }
        if let Some((op::CONDITIONAL, None, [cond, a, b])) = ast::call(l) {
            return self.deeper(|c| c.write_conditional_list_null_test(cond, a, b));
        }
        if let Some((src, steps)) = self.json_key_list(l) {
            return self.write_json_key_list_guard(&src, steps);
        }
        if let Some(src) = self.repeated_json_column(l) {
            self.write_json_array(&src, true)?;
        } else {
            self.visit(l)?;
        }
        self.w(" IS NOT NULL");
        Ok(())
    }

    fn write_conditional_list_null_test(
        &mut self,
        cond: &IdedExpr,
        a: &IdedExpr,
        b: &IdedExpr,
    ) -> R {
        let (a_test, b_test) = (self.has_list_null_test(a), self.has_list_null_test(b));
        let saved = (self.json_int_cast, self.int_division_operand);
        self.json_int_cast = false;
        self.int_division_operand = false;
        let result = (|| {
            if !a_test && !b_test {
                // An operator binds more loosely than IS NOT NULL, `!` too.
                let parens =
                    matches!(ast::call(cond), Some((g, None, _)) if ast::precedence(g) > 0);
                if parens {
                    self.w("(");
                    self.mark_whole(cond);
                }
                self.visit_predicate(cond)?;
                if parens {
                    self.w(")");
                }
                self.w(" IS NOT NULL");
                return Ok(());
            }
            self.case_conditions.insert(cond.id);
            self.w("CASE ");
            self.visit_predicate(cond)?;
            for (when, branch, test) in [
                (" WHEN TRUE THEN ", a, a_test),
                (" WHEN FALSE THEN ", b, b_test),
            ] {
                self.w(when);
                if test {
                    self.write_list_null_test(branch)?;
                } else {
                    self.w("TRUE");
                }
            }
            self.w(" END");
            Ok(())
        })();
        (self.json_int_cast, self.int_division_operand) = saved;
        result
    }

    /// Writes what `write` writes, in `CASE WHEN T(l) THEN ... END` where
    /// `l` has a NULL test.
    pub(super) fn write_list_null_guarded(&mut self, l: &IdedExpr, write: F) -> R {
        if !self.has_list_null_test(l) {
            return write(self);
        }
        self.w("CASE WHEN ");
        self.write_list_null_test(l)?;
        self.w(" THEN ");
        write(self)?;
        self.w(" END");
        Ok(())
    }

    /// `a + b` of lists. On PostgreSQL, whose `||` takes a NULL array as an
    /// empty one, `CASE WHEN T(a) AND T(b) THEN a || b END`, once around a
    /// chain of concatenations. An operand that is `map()` or `filter()`, or
    /// a conditional with a branch that is one, is written by
    /// [`Converter::write_list_concat_operand`].
    pub(super) fn write_list_concatenation(
        &mut self,
        e: &IdedExpr,
        lhs: &IdedExpr,
        rhs: &IdedExpr,
    ) -> R {
        let d = self.d;
        let covered = self.covered_concats.contains(&e.id);
        if !covered && d.guards_list_concatenation() && self.has_list_null_test(e) {
            // The marks hold while the guard is written: the same node may
            // be written again elsewhere (a split's receiver), guarded anew.
            let marked = self.mark_covered_concat(e);
            let result = self.write_list_null_guarded(e, &mut |c: &mut Converter| {
                c.write_list_concatenation(e, lhs, rhs)
            });
            for id in marked {
                self.covered_concats.remove(&id);
            }
            return result;
        }
        d.write_list_concat(
            self,
            &mut |c: &mut Converter| c.write_list_concat_operand(op::ADD, lhs, false),
            &mut |c: &mut Converter| c.write_list_concat_operand(op::ADD, rhs, true),
        )
    }

    /// Records `e` and the concatenations among its operands (through empty
    /// literal operands), which a guard around `e` covers.
    /// Returns the ids it marked that were not marked already.
    fn mark_covered_concat(&mut self, e: &IdedExpr) -> Vec<u64> {
        let mut marked = Vec::new();
        let mut stack = vec![e];
        while let Some(x) = stack.pop() {
            if self.covered_concats.insert(x.id) {
                marked.push(x.id);
            }
            if let Some((l, r)) = ast::binary(x, op::ADD) {
                for operand in [l, r] {
                    let operand = self.skip_empty_concat(operand);
                    if ast::binary(operand, op::ADD).is_some() && self.is_array_expression(operand)
                    {
                        stack.push(operand);
                    }
                }
            }
        }
        marked
    }

    /// Whether `e` is `map()` or `filter()` written as a subquery.
    fn is_built_list(&self, e: &IdedExpr) -> bool {
        ast::comprehension(e).is_some_and(|c| c.kind.gives_list())
            && !self.is_lambda_comprehension_result(e)
    }

    /// An operand of list concatenation. A `map()` or `filter()`, or a
    /// conditional's branch that is one, is guarded in place by `T(r)` on
    /// MySQL and DuckDB, whose subquery over a NULL list gives an empty list;
    /// on MySQL, whose `JSON_ARRAYAGG` over no rows is NULL, its empty result
    /// is an empty list. The operands of a function (MySQL's
    /// `JSON_MERGE_PRESERVE`) take no parentheses.
    pub(super) fn write_list_concat_operand(&mut self, f: &str, e: &IdedExpr, right: bool) -> R {
        let d = self.d;
        // Empty literal operands are left out before the operand is
        // classified: `(l.filter(...) + []) + r` has a filter() operand.
        let e = self.skip_empty_concat_checked(e)?;
        let built = d.guards_built_list_concat_operand() || d.empty_comprehension_list_is_null();
        if built {
            if self.is_built_list(e) {
                return self.write_built_concat_operand(e);
            }
            if let Some((op::CONDITIONAL, None, [cond, a, b])) = ast::call(e) {
                let (a, b) = (
                    self.skip_empty_concat_checked(a)?,
                    self.skip_empty_concat_checked(b)?,
                );
                if self.is_built_list(a) || self.is_built_list(b) {
                    let parens = !d.list_concat_operands_are_arguments();
                    if parens {
                        self.w("(");
                    }
                    self.deeper(|c| c.write_conditional_concat_operand(cond, a, b))?;
                    if parens {
                        self.w(")");
                    }
                    return Ok(());
                }
            }
        }
        if let Some(src) = self.json_array_source(e, true) {
            // A list held in JSON: the dialect's native list of it, of its
            // elements as text where they are strings, and of the declared
            // number type where they are numbers. Where nothing declares
            // the element type the native list has none, and the
            // concatenation is refused (SPEC.md, "JSON lists", "JSON lists
            // of numbers").
            let element = self.json_list_element_type(e);
            let number = element
                .as_deref()
                .filter(|t| matches!(*t, "int" | "uint" | "double"))
                .map(str::to_string);
            if d.json_array_in_concat_is_native() {
                match element.as_deref() {
                    Some("string") | Some("int" | "uint" | "double") => {}
                    Some(t) if t != "dyn" => {
                        return Err(Error::UnsupportedDialectFeature(format!(
                            "a concatenation with a JSON list of {t} is not supported by {}",
                            d.display_name()
                        )));
                    }
                    // A dyn variable, or a repeated JSON column with no
                    // element type: nothing says what its elements are.
                    Some(_) => {
                        return Err(Error::UnsupportedDialectFeature(format!(
                            "a concatenation with a JSON list whose element type is not declared is not supported by {}: a native array needs one",
                            d.display_name()
                        )));
                    }
                    _ => {}
                }
            }
            let is_jsonb = src.is_jsonb;
            let column = self.repeated_json_column(e).is_some();
            return d.write_json_array_in_concat(
                self,
                &mut |c: &mut Converter| c.write_json_array(&src, true),
                is_jsonb,
                number.as_deref(),
                column,
            );
        }
        if d.list_concat_operands_are_arguments() {
            return self.visit(e);
        }
        self.visit_maybe_nested(f, e, right)
    }

    /// `CASE c WHEN TRUE THEN a WHEN FALSE THEN b END`, a branch that is
    /// `map()` or `filter()` written by
    /// [`Converter::write_built_concat_operand`].
    fn write_conditional_concat_operand(
        &mut self,
        cond: &IdedExpr,
        a: &IdedExpr,
        b: &IdedExpr,
    ) -> R {
        self.value_depth += 1;
        self.case_conditions.insert(cond.id);
        let result = (|| {
            self.w("CASE ");
            self.visit_predicate(cond)?;
            for (when, branch) in [(" WHEN TRUE THEN ", a), (" WHEN FALSE THEN ", b)] {
                self.w(when);
                if self.is_built_list(branch) {
                    self.write_built_concat_operand(branch)?;
                } else {
                    self.visit(branch)?;
                }
            }
            self.w(" END");
            Ok(())
        })();
        self.value_depth -= 1;
        result
    }

    /// A `map()` or `filter()` operand of a concatenation: in `CASE WHEN
    /// T(r) THEN ... END` where the dialect guards it in place, and on MySQL
    /// as `COALESCE(..., JSON_ARRAY())`.
    fn write_built_concat_operand(&mut self, e: &IdedExpr) -> R {
        let d = self.d;
        let mut write = |c: &mut Converter| {
            d.write_comprehension_list_in_concat(c, &mut |c: &mut Converter| c.visit(e))
        };
        if d.guards_built_list_concat_operand() {
            return self.write_list_null_guarded(e, &mut write);
        }
        write(self)
    }

    /// Fails where the dialect has no list of lists (BigQuery) and `e` is
    /// one: a column whose elements are lists, or `map()` to lists.
    pub(super) fn check_list_of_lists(&mut self, e: &IdedExpr) -> Result<(), Error> {
        if self.d.supports_lists_of_lists() {
            return Ok(());
        }
        let mut nested = self.is_list_of_lists_column(e)
            || ast::list(e).is_some_and(|l| l.iter().any(|x| self.is_array_expression(x)));
        if let Some(c) = ast::comprehension(e) {
            if let (ast::CompKind::Map | ast::CompKind::MapFilter, Some(t)) = (c.kind, c.transform)
            {
                // The transform is read in the comprehension's scope, where
                // its variable shadows a column of its name.
                *self
                    .comprehension_vars
                    .entry(c.var.to_string())
                    .or_default() += 1;
                nested |= self.is_array_expression(t);
                if let Some(n) = self.comprehension_vars.get_mut(c.var) {
                    *n -= 1;
                }
            }
        }
        if nested {
            return Err(Error::UnsupportedDialectFeature(format!(
                "a list of lists is not supported by {}: it has no array of arrays",
                self.d.display_name()
            )));
        }
        Ok(())
    }
}
