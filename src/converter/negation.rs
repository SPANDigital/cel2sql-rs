//! `!` pushed down to the leaves of its operand, for a dialect whose `NOT`
//! is not SQL's (`SqlDialect::pushes_negation_down`, OpenSearch): De Morgan's
//! laws for `&&` and `||`, the inverse operator for a comparison, and the
//! dialect's negated form of each other leaf it knows (conformance SPEC.md,
//! "OpenSearch", "Negation").

use cel::IdedExpr;

use super::Converter;
use crate::ast::{self, CompKind, op};
use crate::dialect::R;
use crate::error::Error;

fn no_negated_form(what: &str, dialect: &str) -> Error {
    Error::UnsupportedDialectFeature(format!("{what} is not supported by {dialect}"))
}

impl Converter {
    /// Writes the negation of the condition `e`. `in_and` where the result
    /// is an operand of `AND`, where a disjunction is parenthesized.
    pub(super) fn visit_negated(&mut self, e: &IdedExpr, in_and: bool) -> R {
        self.deeper(|c| c.write_negated(e, in_and))
    }

    fn write_negated(&mut self, e: &IdedExpr, in_and: bool) -> R {
        let d = self.d;
        if self.is_json_value_in_empty_list(e) {
            // !(x in []) fails in CEL only where x is missing: x IS NOT NULL.
            // A dyn value may be JSON null, which no field test tells from a
            // missing key (SPEC.md, "Missing keys and JSON null").
            let (value, list) = ast::binary(e, op::IN).expect("x in []");
            self.check_folded_names(list)?;
            if self.is_json_text_access(value) {
                return Err(no_negated_form(
                    "this negation (a JSON null cannot be told from a missing key)",
                    d.display_name(),
                ));
            }
            self.write_comparison_operand(value, list, false, None, false)?;
            self.w(" IS NOT NULL");
            return Ok(());
        }
        if let Some(value) = self.constant_condition(e) {
            self.check_folded_names(e)?;
            d.write_constant_condition(self, !value);
            return Ok(());
        }
        if let Some(operand) = ast::unary(e, op::LOGICAL_NOT) {
            // NOT NOT a is a; a disjunction that is an operand of AND keeps
            // its parentheses.
            let parens = in_and && ast::binary(operand, op::LOGICAL_OR).is_some();
            if parens {
                self.w("(");
            }
            self.visit_predicate(operand)?;
            if parens {
                self.w(")");
            }
            return Ok(());
        }
        if let Some((l, r)) = ast::binary(e, op::LOGICAL_AND) {
            // NOT (a AND b) is NOT a OR NOT b.
            if in_and {
                self.w("(");
            }
            self.visit_negated(l, false)?;
            self.w(" OR ");
            self.visit_negated(r, false)?;
            if in_and {
                self.w(")");
            }
            return Ok(());
        }
        if let Some((l, r)) = ast::binary(e, op::LOGICAL_OR) {
            // NOT (a OR b) is NOT a AND NOT b.
            self.visit_negated(l, true)?;
            self.w(" AND ");
            return self.visit_negated(r, true);
        }
        if let Some((f, None, [_, _])) = ast::call(e) {
            if super::is_comparison(f) || f == op::IN {
                return self.relation(e, true);
            }
        }
        if self.is_boolean_field(e) {
            return d.write_bool_comparison(
                self,
                &mut |c: &mut Converter| c.visit(e),
                false,
                false,
            );
        }
        if let Some((method, obj, args)) = ast::method(e) {
            match method {
                "contains" => return self.visit_contains(obj, args, true),
                "startsWith" | "endsWith" => {
                    return self.visit_like_affix(
                        obj,
                        args,
                        method,
                        method == "startsWith",
                        false,
                        true,
                    );
                }
                "matches" => {
                    let [pattern] = args else {
                        return Err(Error::InvalidArguments(
                            "matches() requires exactly 1 argument".into(),
                        ));
                    };
                    return self.visit_matches(obj, pattern, true);
                }
                _ => {}
            }
        }
        if let Some(("matches", [target, pattern])) = ast::function(e) {
            return self.visit_matches(target, pattern, true);
        }
        if ast::comprehension(e).is_some_and(|c| c.kind == CompKind::Exists) {
            return self.visit_comprehension_negated(e);
        }
        Err(no_negated_form(
            "this negation (NOT is pushed down to the leaves of its operand, and this one has no negated form)",
            d.display_name(),
        ))
    }

    /// `NOT (x IN (a, b))` as `x != a AND x != b`: a non-empty list literal
    /// of numbers or strings only.
    pub(super) fn write_negated_in(&mut self, lhs: &IdedExpr, rhs: &IdedExpr) -> R {
        let d = self.d;
        let elements = ast::list(rhs).filter(|elements| {
            !elements.is_empty()
                && elements.iter().all(|x| {
                    ast::literal(x).is_some()
                        && !ast::is_null_literal(x)
                        && ast::bool_literal(x).is_none()
                        && !ast::is_bytes_literal(x)
                })
        });
        let Some(elements) = elements else {
            return Err(no_negated_form(
                "this negated membership test (it needs a non-empty list literal of numbers or strings)",
                d.display_name(),
            ));
        };
        let column = self.is_null_column(lhs);
        for (i, element) in elements.iter().enumerate() {
            if i > 0 {
                self.w(" AND ");
            }
            let mut write_lhs =
                |c: &mut Converter| c.write_comparison_operand(lhs, element, false, None, false);
            let mut write_rhs =
                |c: &mut Converter| c.write_comparison_operand(element, lhs, false, None, false);
            if column {
                // NOT x = a selects a missing x, as CEL's null != a is true
                // (SPEC.md, "NULL columns").
                d.write_null_safe_ne(self, &mut write_lhs, &mut write_rhs)?;
                continue;
            }
            write_lhs(self)?;
            self.w(" != ");
            write_rhs(self)?;
        }
        Ok(())
    }
}
