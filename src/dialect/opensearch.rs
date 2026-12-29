//! OpenSearch SQL.
//!
//! The SQL plugin of OpenSearch (`POST _plugins/_sql`) is MySQL-flavoured, but
//! OpenSearch is a search engine: no array values, no JSON functions, no
//! subqueries used as values. The SQL written is what the plugin's current
//! engine runs, as settled against OpenSearch 3.5.0 by the conformance suite
//! (SPEC.md, "OpenSearch"): `NOT` is pushed down to the leaves, booleans are
//! compared with `= true`/`= false`, `exists()` is a predicate on the
//! multi-valued field or on `nested(list.field, list)`, `REGEXP` matches the
//! whole string so the pattern is wrapped, and `LIKE` (which ignores case) and
//! `LENGTH` (which counts bytes) are not used.

use super::{DateKind, F, R, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::util;

/// OpenSearch SQL (the SQL plugin of OpenSearch 3.x).
pub(crate) struct OpenSearch;

/// The keywords of the OpenSearch SQL grammar that cannot be a bare
/// identifier (function names such as `nested` can).
const RESERVED: &[&str] = &[
    "all",
    "and",
    "as",
    "asc",
    "between",
    "boolean",
    "by",
    "case",
    "cast",
    "cross",
    "date",
    "datetime",
    "day",
    "delete",
    "desc",
    "describe",
    "distinct",
    "double",
    "else",
    "end",
    "escape",
    "exists",
    "false",
    "first",
    "float",
    "from",
    "group",
    "having",
    "hour",
    "in",
    "inner",
    "int",
    "integer",
    "interval",
    "is",
    "join",
    "last",
    "left",
    "like",
    "limit",
    "long",
    "match",
    "microsecond",
    "minus",
    "minute",
    "missing",
    "month",
    "natural",
    "not",
    "null",
    "nulls",
    "on",
    "or",
    "order",
    "outer",
    "over",
    "partition",
    "quarter",
    "regexp",
    "right",
    "second",
    "select",
    "show",
    "string",
    "then",
    "time",
    "timestamp",
    "true",
    "union",
    "using",
    "week",
    "when",
    "where",
    "year",
];

fn unsupported(feature: &str) -> Error {
    Error::UnsupportedDialectFeature(format!("{feature} is not supported in OpenSearch SQL"))
}

/// Whether `s` is exactly one parenthesized group, ignoring parentheses in
/// single-quoted string literals.
fn is_single_paren_group(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 2 || b[0] != b'(' || b[b.len() - 1] != b')' {
        return false;
    }
    let mut depth = 0i32;
    let mut in_string = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_string {
            if c == b'\'' {
                if b.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_string = false;
            }
        } else if c == b'\'' {
            in_string = true;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 && i != b.len() - 1 {
                return false;
            }
        }
        i += 1;
    }
    depth == 0 && !in_string
}

/// REGEXP is Java's `Pattern.matches`, which matches the whole string; CEL's
/// `matches()` matches any part of it.
const REGEX_PREFIX: &str = "[\\s\\S]*(?:";
const REGEX_SUFFIX: &str = ")[\\s\\S]*";

/// Validates an RE2 pattern and wraps it to match any part of the string.
/// A leading `(?i)` stays inline, so the pattern never ignores case
/// separately.
fn convert_re2_to_opensearch(re2: &str) -> Result<(String, bool), Error> {
    let to_validate = re2.strip_prefix("(?i)").unwrap_or(re2);
    util::validate_regex_common(to_validate, util::BraceMode::CountOnly, true)?;
    Ok((format!("{REGEX_PREFIX}{re2}{REGEX_SUFFIX}"), false))
}

impl OpenSearch {
    /// `(target REGEXP pattern) = 1`, or `!= 1` negated: REGEXP gives an
    /// integer, not a boolean.
    fn write_regex(&self, c: &mut Converter, target: F, pattern: F, negated: bool) -> R {
        c.w("(");
        target(c)?;
        c.w(" REGEXP ");
        pattern(c)?;
        c.w(if negated { ") != 1" } else { ") = 1" });
        Ok(())
    }

    fn write_literal_regex(&self, c: &mut Converter, target: F, pattern: &str, negated: bool) -> R {
        self.write_regex(
            c,
            target,
            &mut |c: &mut Converter| {
                self.write_string_literal(c, pattern);
                Ok(())
            },
            negated,
        )
    }

    /// A pattern known only when the query runs, wrapped in SQL.
    fn write_column_regex(&self, c: &mut Converter, target: F, pattern: F, negated: bool) -> R {
        self.write_regex(
            c,
            target,
            &mut |c: &mut Converter| {
                c.w("CONCAT(");
                self.write_string_literal(c, REGEX_PREFIX);
                c.w(", ");
                pattern(c)?;
                c.w(", ");
                self.write_string_literal(c, REGEX_SUFFIX);
                c.w(")");
                Ok(())
            },
            negated,
        )
    }
}

impl SqlDialect for OpenSearch {
    fn modulo_operator(&self) -> Option<&'static str> {
        // MOD() takes the sign of the divisor (MOD(-10, 7) is 4); % that of
        // the dividend.
        Some("%")
    }

    fn write_json_int(&self, c: &mut Converter, _cel_type: &str, access: F) -> R {
        // A long already: the numeric form.
        self.write_json_number(c, access)
    }

    fn json_int_is_one_term(&self) -> bool {
        false
    }

    fn display_name(&self) -> &'static str {
        "OpenSearch"
    }

    fn as_dyn(&self) -> &dyn SqlDialect {
        self
    }

    fn write_string_literal(&self, c: &mut Converter, value: &str) {
        // A backslash before a quote or another backslash escapes it.
        c.w("'");
        c.w(&value.replace('\\', "\\\\").replace('\'', "''"));
        c.w("'");
    }

    fn check_bytes_literal(&self) -> R {
        Err(unsupported("a bytes literal"))
    }

    fn write_bytes_literal(&self, _c: &mut Converter, _value: &[u8]) {
        // Unreachable: check_bytes_literal refuses every bytes literal.
    }

    fn write_param_placeholder(&self, c: &mut Converter, _index: usize) {
        c.w("?");
    }

    fn write_string_concat(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        c.w("CONCAT(");
        lhs(c)?;
        c.w(", ");
        rhs(c)?;
        c.w(")");
        Ok(())
    }

    fn write_list_concat(&self, _c: &mut Converter, _lhs: F, _rhs: F) -> R {
        Err(unsupported("list concatenation"))
    }

    fn write_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        _case_insensitive: bool,
    ) -> R {
        self.write_literal_regex(c, target, pattern, false)
    }

    fn write_negated_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        _case_insensitive: bool,
    ) -> R {
        self.write_literal_regex(c, target, pattern, true)
    }

    fn write_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        self.write_column_regex(c, target, pattern, false)
    }

    fn write_negated_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        self.write_column_regex(c, target, pattern, true)
    }

    fn write_boolean_field_predicate(&self, c: &mut Converter, field: F) -> R {
        // A bare boolean column as a predicate is silently ignored.
        field(c)?;
        c.w(" = true");
        Ok(())
    }

    fn write_bool_comparison(&self, c: &mut Converter, x: F, value: bool, is_not: bool) -> R {
        // IS TRUE runs on the legacy engine only. NOT x = true is a must_not
        // query, which selects a document whose x is NULL or missing.
        if is_not {
            c.w("NOT ");
        }
        x(c)?;
        c.w(if value { " = true" } else { " = false" });
        Ok(())
    }

    fn write_condition_bool_comparison(
        &self,
        c: &mut Converter,
        x: F,
        value: bool,
        is_not: bool,
    ) -> R {
        c.w("(");
        x(c)?;
        c.w(if is_not { ") != " } else { ") = " });
        c.w(if value { "true" } else { "false" });
        Ok(())
    }

    fn write_null_safe_ne(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        // NOT x = v is a must_not query, which selects a document with no
        // value, as CEL's null != v is true.
        c.w("NOT ");
        lhs(c)?;
        c.w(" = ");
        rhs(c)
    }

    fn write_null_safe_eq(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        // In a CASE condition, which runs as a script, x = v is NULL for a
        // missing field.
        lhs(c)?;
        c.w(" IS NOT NULL AND ");
        lhs(c)?;
        c.w(" = ");
        rhs(c)
    }

    fn null_safe_eq_in_case_condition_only(&self) -> bool {
        true
    }

    fn literal_list_membership_is_null_safe(&self) -> bool {
        true
    }

    fn write_constant_condition(&self, c: &mut Converter, value: bool) {
        // The plugin drops a boolean literal used as a condition.
        c.w(if value { "1 = 1" } else { "1 = 0" });
    }

    fn pushes_negation_down(&self) -> bool {
        // NOT c is a must_not query: it selects a document whose field is
        // missing or null, where SQL's NOT selects nothing for NULL.
        true
    }

    fn write_like_escape(&self, _c: &mut Converter) {
        // No ESCAPE clause; a backslash-prefixed % or _ is literal.
    }

    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        // The only list is a literal value list.
        elem(c)?;
        c.w(" IN ");
        let start = c.len();
        array(c)?;
        let written = c.take_from(start);
        if !is_single_paren_group(&written) {
            return Err(unsupported("a membership test against a non-literal list"));
        }
        c.w(&written);
        Ok(())
    }

    fn type_name(&self, cel_type: &str) -> String {
        match cel_type {
            "bool" => "BOOLEAN",
            "double" => "DOUBLE",
            "int" | "uint" => "LONG",
            "string" => "STRING",
            other => return other.to_ascii_uppercase(),
        }
        .to_string()
    }

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R {
        // Object sub-fields are typed by the index mapping.
        x(c)
    }

    fn write_epoch_extract(&self, c: &mut Converter, x: F) -> R {
        // UNIX_TIMESTAMP returns a double.
        c.w("CAST(UNIX_TIMESTAMP(");
        x(c)?;
        c.w(") AS LONG)");
        Ok(())
    }

    fn write_timestamp_cast(&self, c: &mut Converter, x: F) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS TIMESTAMP)");
        Ok(())
    }

    fn write_timestamp_from_unix_seconds(&self, c: &mut Converter, n: F) -> R {
        // CAST takes a string, a date, a time or a timestamp, not an int.
        c.w("FROM_UNIXTIME(");
        n(c)?;
        c.w(")");
        Ok(())
    }

    fn write_array_literal_open(&self, c: &mut Converter) {
        c.w("(");
    }

    fn write_array_literal_close(&self, c: &mut Converter) {
        c.w(")");
    }

    fn write_array_length(&self, _c: &mut Converter, _dimension: u32, _x: F) -> R {
        Err(unsupported("array length"))
    }

    fn write_list_index(&self, _c: &mut Converter, _array: F, _index: F) -> R {
        Err(unsupported("list indexing"))
    }

    fn write_list_index_const(&self, _c: &mut Converter, _array: F, _index: i64) -> R {
        Err(unsupported("list indexing"))
    }

    fn write_json_path_index(&self, _c: &mut Converter, _base: F, _keys: &[String], _i: i64) -> R {
        Err(unsupported("list indexing"))
    }

    fn write_empty_typed_array(&self, c: &mut Converter, _type_name: &str) {
        // x IN (NULL) is never true.
        c.w("(NULL)");
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &str,
        _is_final: bool,
    ) -> R {
        // Object sub-fields are addressed by dot path.
        self.validate_field_name(field)?;
        base(c)?;
        c.w(".");
        c.w(field);
        Ok(())
    }

    fn write_json_existence(&self, _c: &mut Converter, _jsonb: bool, _field: &str, _base: F) -> R {
        // A JSON null is not indexed, so it cannot be told from a missing key.
        Err(unsupported("has() on a field of a JSON or map value"))
    }

    fn write_json_path_existence(
        &self,
        _c: &mut Converter,
        _is_jsonb: bool,
        _base: F,
        _keys: &[String],
    ) -> R {
        Err(unsupported("has() on a field of a JSON or map value"))
    }

    fn write_json_array_elements(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        _as_text: bool,
        x: F,
    ) -> R {
        x(c)
    }

    fn write_json_array_length(&self, _c: &mut Converter, _x: F, _is_jsonb: bool) -> R {
        Err(unsupported("array length"))
    }

    fn write_json_array_membership(
        &self,
        _c: &mut Converter,
        _json_func: &str,
        _elem: F,
        _array: F,
    ) -> R {
        // Expressions over a multi-valued field see only its first value.
        Err(unsupported("a membership test on a multi-value field"))
    }

    fn write_nested_json_array_membership(&self, _c: &mut Converter, _elem: F, _array: F) -> R {
        Err(unsupported("a membership test on a multi-value field"))
    }

    fn supports_duration_values(&self) -> bool {
        // An interval of microseconds compares wrongly, and there is no - of
        // two timestamps.
        false
    }

    fn write_duration(&self, c: &mut Converter, value: i128, unit: &str) {
        // No MILLISECOND unit: milliseconds are written in microseconds.
        if unit == "MILLISECOND" {
            c.w(&format!("INTERVAL {} MICROSECOND", value * 1000));
        } else {
            c.w(&format!("INTERVAL {value} {unit}"));
        }
    }

    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R {
        if tz.is_some() {
            return Err(unsupported("time zone conversion in date extraction"));
        }
        match part {
            "DOW" => {
                c.w("DAYOFWEEK(");
                x(c)?;
                c.w(") - 1");
            }
            "DOY" => {
                c.w("DAYOFYEAR(");
                x(c)?;
                c.w(")");
            }
            "MILLISECONDS" => {
                c.w("FLOOR(MICROSECOND(");
                x(c)?;
                c.w(") / 1000)");
            }
            _ => {
                c.w(&format!("EXTRACT({part} FROM "));
                x(c)?;
                c.w(")");
            }
        }
        Ok(())
    }

    fn write_timestamp_arithmetic(&self, c: &mut Converter, op: &str, ts: F, dur: F) -> R {
        c.w(match op {
            "+" => "DATE_ADD(",
            "-" => "DATE_SUB(",
            _ => return Err(unsupported(&format!("timestamp arithmetic operator {op}"))),
        });
        ts(c)?;
        c.w(", ");
        dur(c)?;
        c.w(")");
        Ok(())
    }

    fn write_conditional_int_literal(&self, c: &mut Converter, literal: F) -> R {
        // The branches of a CASE must have one type; an int column is a LONG.
        c.w("CAST(");
        literal(c)?;
        c.w(" AS LONG)");
        Ok(())
    }

    fn write_temporal_arithmetic(
        &self,
        c: &mut Converter,
        op: &str,
        kind: DateKind,
        value: F,
        dur: F,
    ) -> R {
        // There is no + or - between a date or time and an interval;
        // DATE_ADD of a TIME is a TIMESTAMP, cast back.
        if kind != DateKind::Time {
            return self.write_timestamp_arithmetic(c, op, value, dur);
        }
        c.w("CAST(");
        self.write_timestamp_arithmetic(c, op, value, dur)?;
        c.w(" AS TIME)");
        Ok(())
    }

    fn write_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R {
        c.w("LOCATE(");
        needle(c)?;
        c.w(", ");
        haystack(c)?;
        c.w(") > 0");
        Ok(())
    }

    fn write_negated_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R {
        // LOCATE of a missing field is NULL, which no comparison selects.
        c.w("LOCATE(");
        needle(c)?;
        c.w(", ");
        haystack(c)?;
        c.w(") <= 0");
        Ok(())
    }

    fn affix_match_uses_like(&self) -> bool {
        // LIKE ignores case.
        false
    }

    fn write_starts_with(&self, c: &mut Converter, s: F, prefix: F, negated: bool) -> R {
        c.w("LOCATE(");
        prefix(c)?;
        c.w(", ");
        s(c)?;
        c.w(if negated { ") != 1" } else { ") = 1" });
        Ok(())
    }

    fn write_ends_with(&self, c: &mut Converter, s: F, suffix: F, negated: bool) -> R {
        // The suffix is a prefix of the reversed string.
        c.w("LOCATE(REVERSE(");
        suffix(c)?;
        c.w("), REVERSE(");
        s(c)?;
        c.w(if negated { ")) != 1" } else { ")) = 1" });
        Ok(())
    }

    fn write_string_length(&self, _c: &mut Converter, _x: F) -> R {
        // LENGTH counts bytes, and there is no CHAR_LENGTH.
        Err(unsupported("the length of a string in characters"))
    }

    fn write_substring_int(&self, c: &mut Converter, x: F, _grouped: bool) -> R {
        // SUBSTRING takes INTEGER positions; a CEL int is a LONG.
        c.w("CAST(");
        x(c)?;
        c.w(" AS INT)");
        Ok(())
    }

    fn casts_index_of_offset_sum(&self) -> bool {
        true
    }

    fn write_unary_minus(&self, c: &mut Converter, x: F) -> R {
        // Unary minus of anything but a number literal does not parse.
        c.w("0 - ");
        x(c)
    }

    fn write_split(&self, _c: &mut Converter, _s: F, _delim: F) -> R {
        Err(unsupported("split()"))
    }

    fn write_split_with_limit(&self, _c: &mut Converter, _s: F, _d: F, _limit: i64) -> R {
        Err(unsupported("split()"))
    }

    fn write_split_short(&self, _c: &mut Converter, _s: F, _limit: i64) -> R {
        Err(unsupported("split()"))
    }

    fn write_join(&self, _c: &mut Converter, _array: F, _delim: F) -> R {
        Err(unsupported("join()"))
    }

    fn write_format(
        &self,
        _c: &mut Converter,
        _fmt: &str,
        _n_args: usize,
        _arg: &mut dyn FnMut(&mut Converter, usize) -> R,
    ) -> R {
        Err(unsupported("format()"))
    }

    fn write_unnest(&self, c: &mut Converter, source: F) -> R {
        // Unreachable: exists_as_field_predicate.
        source(c)
    }

    fn write_comprehension_exists(&self, _c: &mut Converter, _body: F) -> R {
        Err(unsupported("a subquery over a list"))
    }

    fn write_comprehension_not_exists(&self, _c: &mut Converter, _body: F) -> R {
        Err(unsupported("all()"))
    }

    fn exists_as_field_predicate(&self) -> bool {
        // A comparison of a multi-valued field with a constant matches a
        // document if any value matches, which is what exists() means.
        true
    }

    fn write_nested_field(&self, c: &mut Converter, field: F, list: F) -> R {
        // The second argument names the nested field.
        c.w("nested(");
        field(c)?;
        c.w(", ");
        list(c)?;
        c.w(")");
        Ok(())
    }

    fn supports_subquery_expressions(&self) -> bool {
        false
    }

    fn write_array_subquery_open(&self, c: &mut Converter) {
        c.w("(SELECT ");
    }

    fn write_array_subquery_expr_close(&self, _c: &mut Converter) {}

    fn convert_regex(&self, re2: &str) -> Result<(String, bool), Error> {
        convert_re2_to_opensearch(re2)
    }

    fn write_struct_open(&self, c: &mut Converter) {
        c.w("(");
    }

    fn max_identifier_length(&self) -> usize {
        0
    }

    fn validate_field_name(&self, name: &str) -> R {
        // Identifiers are never quoted, so only bare identifiers are accepted.
        util::validate_sql_field_name(name, RESERVED, "OpenSearch SQL", 0)
    }

    fn validate_column_name(&self, name: &str) -> R {
        self.validate_field_name(name)
    }

    fn supports_native_arrays(&self) -> bool {
        false
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_lists_are_one_group() {
        assert!(is_single_paren_group("(1, 2)"));
        assert!(is_single_paren_group("('a)', 'b')"));
        assert!(!is_single_paren_group("(1) || (2)"));
        assert!(!is_single_paren_group("tags"));
    }

    #[test]
    fn patterns_are_wrapped() {
        assert_eq!(
            convert_re2_to_opensearch("(?i)^a$").unwrap().0,
            "[\\s\\S]*(?:(?i)^a$)[\\s\\S]*"
        );
    }
}
