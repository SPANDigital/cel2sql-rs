//! MySQL.

use super::{F, JsonKind, R, Sought, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::path::Step;
use crate::reserved;
use crate::util;

/// MySQL 8.0 and later. Lists are JSON arrays.
pub(crate) struct MySql;

/// SPEC.md's reserved words for the dialect (appendix "Reserved words").
const RESERVED: &[&str] = reserved::MYSQL;

fn no_split() -> Error {
    Error::UnsupportedDialectFeature(
        "split() is not supported by MySQL: it has no function that splits a string into an array"
            .into(),
    )
}

/// The keys as one MySQL JSON path string, each `'` doubled; around a
/// computed index, `CONCAT('$.rows[', K, '].a')`.
fn write_json_path_string(c: &mut Converter, keys: &[Step]) -> R {
    crate::path::write_quoted_path(c, keys, crate::path::Concat::Function("CONCAT"))
}

/// The read of `keys` in `base`, as text or as JSON, with no test of the
/// lists it indexes: `x->>'$.a.b'`, or `JSON_UNQUOTE(JSON_EXTRACT(x,
/// CONCAT(...)))` where an index is computed (`->>` takes a literal path).
fn write_raw_read(c: &mut Converter, base: F, keys: &[Step], text: bool) -> R {
    if crate::path::has_computed(keys) {
        c.w(if text {
            "JSON_UNQUOTE(JSON_EXTRACT("
        } else {
            "JSON_EXTRACT("
        });
        base(c)?;
        c.w(", ");
        write_json_path_string(c, keys)?;
        c.w(if text { "))" } else { ")" });
        return Ok(());
    }
    base(c)?;
    c.w(if text { "->>" } else { "->" });
    write_json_path_string(c, keys)
}

/// The position of each list index in `keys`: the lists the path indexes,
/// each tested to be an array, a last index's too (SPEC.md, "JSON key
/// chains", "An index reads only a list").
fn indexed_lists(keys: &[Step]) -> Vec<usize> {
    (0..keys.len()).filter(|&i| keys[i].is_index()).collect()
}

/// `JSON_TYPE(x->'$.rows') = 'ARRAY' AND ...`: each list the path indexes
/// is an array. MySQL reads `[0]` of a value that is not an array as the
/// value itself (SPEC.md, "JSON key chains", "A chain after a list index").
fn write_array_tests(c: &mut Converter, base: F, keys: &[Step], lists: &[usize]) -> R {
    for (n, &i) in lists.iter().enumerate() {
        if n > 0 {
            c.w(" AND ");
        }
        c.w("JSON_TYPE(");
        if i == 0 {
            base(c)?;
        } else {
            write_raw_read(c, &mut *base, &keys[..i], false)?;
        }
        c.w(") = 'ARRAY'");
    }
    Ok(())
}

/// `read`, made only where each list the path `keys` indexes is an array:
/// `CASE WHEN <array tests> THEN <read> END`; `read` alone where the path
/// indexes no list. A read through an index that reads nothing is `NULL`.
fn guard_indexed_read(
    c: &mut Converter,
    base: F,
    keys: &[Step],
    read: &mut dyn FnMut(&mut Converter, F) -> R,
) -> R {
    if crate::path::reads_nothing(keys) {
        c.w("NULL");
        return Ok(());
    }
    let lists = indexed_lists(keys);
    if lists.is_empty() {
        return read(c, base);
    }
    c.w("CASE WHEN ");
    write_array_tests(c, &mut *base, keys, &lists)?;
    c.w(" THEN ");
    read(c, base)?;
    c.w(" END");
    Ok(())
}

/// `JSON_CONTAINS_PATH(x, 'one', '$.a.b')`.
fn write_contains_path(c: &mut Converter, base: F, keys: &[Step]) -> R {
    c.w("JSON_CONTAINS_PATH(");
    base(c)?;
    c.w(", 'one', ");
    write_json_path_string(c, keys)?;
    c.w(")");
    Ok(())
}

impl SqlDialect for MySql {
    fn has_typed_json_arrays(&self) -> bool {
        false
    }

    fn supports_conditional_durations(&self) -> bool {
        // CASE ... THEN INTERVAL 1 HOUR ... END is a syntax error.
        false
    }

    fn int_division_operator(&self) -> Option<&'static str> {
        // / of two ints is a DECIMAL (7 / 2 is 3.5000).
        Some("DIV")
    }

    fn display_name(&self) -> &'static str {
        "MySQL"
    }

    fn as_dyn(&self) -> &dyn SqlDialect {
        self
    }

    fn write_string_literal(&self, c: &mut Converter, value: &str) {
        // A backslash escapes in a MySQL string unless NO_BACKSLASH_ESCAPES is
        // on, which it is not by default. Backslashes are doubled first.
        c.w("'");
        c.w(&value.replace('\\', "\\\\").replace('\'', "''"));
        c.w("'");
    }

    fn write_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        c.w(&format!("X'{}'", util::hex(value)));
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

    fn write_like_pattern_concat(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        // || is logical OR on MySQL.
        self.write_string_concat(c, lhs, rhs)
    }

    fn write_comprehension_list_in_concat(&self, c: &mut Converter, list: F) -> R {
        // JSON_ARRAYAGG over no rows is NULL, and JSON_MERGE_PRESERVE of a
        // NULL is NULL.
        c.w("COALESCE(");
        list(c)?;
        c.w(", JSON_ARRAY())");
        Ok(())
    }

    fn json_array_in_concat_is_native(&self) -> bool {
        false
    }

    fn write_json_array_in_concat(
        &self,
        c: &mut Converter,
        array: F,
        _is_jsonb: bool,
        _number: Option<&str>,
        _column: bool,
    ) -> R {
        // Lists are JSON arrays already.
        array(c)
    }

    fn guards_built_list_concat_operand(&self) -> bool {
        true
    }

    fn list_concat_operands_are_arguments(&self) -> bool {
        true
    }

    fn empty_comprehension_list_is_null(&self) -> bool {
        true
    }

    fn write_list_concat(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        // Lists are JSON arrays; CONCAT of two is not JSON.
        c.w("JSON_MERGE_PRESERVE(");
        lhs(c)?;
        c.w(", ");
        rhs(c)?;
        c.w(")");
        Ok(())
    }

    fn write_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        case_insensitive: bool,
    ) -> R {
        if case_insensitive {
            // REGEXP follows the column's collation; match type 'i' ignores
            // case whatever the collation.
            c.w("REGEXP_LIKE(");
            target(c)?;
            c.w(", ");
            self.write_string_literal(c, pattern);
            c.w(", 'i')");
            return Ok(());
        }
        target(c)?;
        c.w(" REGEXP ");
        self.write_string_literal(c, pattern);
        Ok(())
    }

    fn write_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        target(c)?;
        c.w(" REGEXP ");
        pattern(c)
    }

    fn write_null_safe_ne(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        c.w("NOT (");
        lhs(c)?;
        c.w(" <=> ");
        rhs(c)?;
        c.w(")");
        Ok(())
    }

    fn write_null_safe_eq(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" <=> ");
        rhs(c)
    }

    fn literal_list_membership_is_null_safe(&self) -> bool {
        // JSON_OVERLAPS(JSON_ARRAY(NULL), ...) is false.
        true
    }

    fn write_like_escape(&self, c: &mut Converter) {
        c.w(" ESCAPE '\\\\'");
    }

    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        c.w("JSON_OVERLAPS(JSON_ARRAY(");
        elem(c)?;
        c.w("), ");
        array(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_value_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        // MEMBER OF is NULL for a NULL value, where CEL fails.
        elem(c)?;
        c.w(" MEMBER OF(");
        array(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_value_in_json_array(
        &self,
        c: &mut Converter,
        _json_func: Option<&str>,
        elem: F,
        array: F,
    ) -> R {
        self.write_json_value_membership(c, elem, array)
    }

    fn json_uint_type(&self) -> Option<&'static str> {
        Some("UNSIGNED")
    }

    fn type_name(&self, cel_type: &str) -> String {
        match cel_type {
            "bool" | "uint" => "UNSIGNED",
            "bytes" => "BINARY",
            // Unqualified DECIMAL is DECIMAL(10, 0), which rounds 1.5 to 2;
            // DOUBLE keeps the fraction and the range of a CEL double
            // (MySQL 8.0.17 and later).
            "double" => "DOUBLE",
            "int" => "SIGNED",
            "string" => "CHAR",
            "timestamp" => "DATETIME",
            other => return other.to_ascii_uppercase(),
        }
        .to_string()
    }

    fn write_bool_to_string_cast(&self, c: &mut Converter, x: F, negated: F, nullable: bool) -> R {
        // TRUE is 1 on MySQL; CEL's string(true) is "true". NULL stays NULL.
        c.w("CASE WHEN ");
        x(c)?;
        if !nullable {
            c.w(" THEN 'true' ELSE 'false' END");
            return Ok(());
        }
        c.w(" THEN 'true' WHEN ");
        negated(c)?;
        c.w(" THEN 'false' END");
        Ok(())
    }

    fn write_string_length(&self, c: &mut Converter, x: F) -> R {
        // LENGTH counts bytes on MySQL.
        c.w("CHAR_LENGTH(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R {
        x(c)?;
        c.w(" + 0");
        Ok(())
    }

    fn write_epoch_extract(&self, c: &mut Converter, x: F) -> R {
        c.w("UNIX_TIMESTAMP(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_timestamp_cast(&self, c: &mut Converter, x: F) -> R {
        // CAST(x AS DATETIME) is DATETIME(0), which rounds a fraction in x
        // away; DATETIME(6) keeps it and still equals a whole second stored
        // (SPEC.md, "Timestamp literals").
        c.w("CAST(");
        x(c)?;
        c.w(" AS DATETIME(6))");
        Ok(())
    }

    fn write_timestamp_from_unix_seconds(&self, c: &mut Converter, n: F) -> R {
        // CAST(n AS DATETIME(6)) of an int is NULL, and FROM_UNIXTIME(n)
        // writes the instant in the session's time zone and is NULL for a
        // negative n. The epoch moved by n seconds is the UTC DATETIME in any
        // session; n is the INTERVAL quantity, which MySQL reads whole.
        c.w("TIMESTAMP '1970-01-01 00:00:00' + INTERVAL ");
        n(c)?;
        c.w(" SECOND");
        Ok(())
    }

    fn write_timestamp_literal_cast(&self, c: &mut Converter, x: F, text: &str) -> R {
        // A literal of a whole second is CAST(s AS DATETIME); one with a
        // fraction DATETIME(6), as any other string is.
        if !super::timestamp_literal_has_fraction(text) {
            c.w("CAST(");
            x(c)?;
            c.w(" AS DATETIME)");
            return Ok(());
        }
        self.write_timestamp_cast(c, x)
    }

    fn write_array_literal_open(&self, c: &mut Converter) {
        c.w("JSON_ARRAY(");
    }

    fn write_array_literal_close(&self, c: &mut Converter) {
        c.w(")");
    }

    fn write_list_column_length(&self, c: &mut Converter, list: F) -> R {
        c.w("JSON_LENGTH(");
        list(c)?;
        c.w(")");
        Ok(())
    }

    fn write_array_length(&self, c: &mut Converter, _dimension: u32, x: F) -> R {
        c.w("COALESCE(JSON_LENGTH(");
        x(c)?;
        c.w("), 0)");
        Ok(())
    }

    fn write_list_index(&self, c: &mut Converter, array: F, index: F) -> R {
        c.w("JSON_EXTRACT(");
        array(c)?;
        c.w(", CONCAT('$[', ");
        index(c)?;
        c.w(", ']'))");
        Ok(())
    }

    fn write_list_index_const(&self, c: &mut Converter, array: F, index: i64) -> R {
        c.w("JSON_EXTRACT(");
        array(c)?;
        c.w(&format!(", '$[{index}]')"));
        Ok(())
    }

    fn write_string_list_index_const(
        &self,
        c: &mut Converter,
        array: F,
        index: i64,
        column: bool,
    ) -> R {
        // JSON_EXTRACT keeps the JSON quotes of a string, which CONCAT
        // keeps too (SPEC.md, "Indexes into lists of strings on MySQL").
        if column {
            array(c)?;
            c.w(&format!("->>'$[{index}]'"));
            return Ok(());
        }
        c.w("JSON_UNQUOTE(");
        self.write_list_index_const(c, array, index)?;
        c.w(")");
        Ok(())
    }

    fn write_string_list_index(&self, c: &mut Converter, array: F, index: F) -> R {
        c.w("JSON_UNQUOTE(");
        self.write_list_index(c, array, index)?;
        c.w(")");
        Ok(())
    }

    fn write_empty_typed_array(&self, c: &mut Converter, _type_name: &str) {
        c.w("JSON_ARRAY()");
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &Step,
        is_final: bool,
    ) -> R {
        write_raw_read(c, base, std::slice::from_ref(field), is_final)
    }

    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        // -> and ->> take a column on the left, so a nested access is one path.
        guard_indexed_read(c, base, keys, &mut |c: &mut Converter, base: F| {
            write_raw_read(c, base, keys, true)
        })
    }

    fn write_json_path_as_json(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        guard_indexed_read(c, base, keys, &mut |c: &mut Converter, base: F| {
            write_raw_read(c, base, keys, false)
        })
    }

    fn write_json_number_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        _is_jsonb: bool,
    ) -> Result<bool, Error> {
        c.w("JSON_TYPE(");
        self.write_json_path_as_json(c, base, keys)?;
        c.w(") IN ('INTEGER', 'UNSIGNED INTEGER', 'DOUBLE', 'DECIMAL')");
        Ok(true)
    }

    /// Through a computed index the read is guarded (`CASE WHEN <array>
    /// THEN ... END`), and its number is read from it as JSON:
    /// `JSON_UNQUOTE(J) + 0`.
    fn write_json_index_number(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        if !crate::path::has_computed(keys) {
            return self.write_json_number(c, &mut |c: &mut Converter| {
                self.write_json_path(c, &mut *base, keys)
            });
        }
        c.w("JSON_UNQUOTE(");
        self.write_json_path_as_json(c, base, keys)?;
        c.w(") + 0");
        Ok(())
    }

    fn list_index_int_type(&self) -> &'static str {
        "SIGNED"
    }

    fn write_json_existence(&self, c: &mut Converter, _is_jsonb: bool, field: &str, base: F) -> R {
        c.w("JSON_CONTAINS_PATH(");
        base(c)?;
        c.w(&format!(", 'one', '$.{}')", field.replace('\'', "''")));
        Ok(())
    }

    fn write_json_path_existence(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[Step],
    ) -> R {
        guard_indexed_read(c, base, keys, &mut |c: &mut Converter, base: F| {
            write_contains_path(c, base, keys)
        })
    }

    /// In the guard of `has()` the array tests join the test of the parent:
    /// `CASE WHEN JSON_TYPE(x->'$.rows') = 'ARRAY' AND JSON_TYPE(x->'$.rows[0].a')
    /// = 'OBJECT' THEN JSON_CONTAINS_PATH(...) END`.
    fn write_json_has_guard(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[Step],
    ) -> R {
        let parents = &keys[..keys.len() - 1];
        let lists = indexed_lists(keys);
        c.w("CASE WHEN ");
        if !lists.is_empty() {
            write_array_tests(c, &mut *base, keys, &lists)?;
            c.w(" AND ");
        }
        c.w("JSON_TYPE(");
        if parents.is_empty() {
            base(c)?;
        } else {
            write_raw_read(c, &mut *base, parents, false)?;
        }
        c.w(") = 'OBJECT' THEN ");
        write_contains_path(c, base, keys)?;
        c.w(" END");
        Ok(())
    }

    fn json_kind_type_test(&self, kind: JsonKind) -> Option<&'static str> {
        Some(match kind {
            JsonKind::Number => " IN ('INTEGER', 'UNSIGNED INTEGER', 'DOUBLE', 'DECIMAL')",
            JsonKind::String => " = 'STRING'",
            JsonKind::Bool => " = 'BOOLEAN'",
            JsonKind::Array => " = 'ARRAY'",
        })
    }

    fn write_json_element_kind_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
        _is_jsonb: bool,
        kind: JsonKind,
    ) -> R {
        c.w(&format!("JSON_TYPE({iter_var}.`$value`) "));
        c.w(match kind {
            JsonKind::Number => "IN ('INTEGER', 'UNSIGNED INTEGER', 'DOUBLE', 'DECIMAL')",
            JsonKind::String => "= 'STRING'",
            JsonKind::Bool => "= 'BOOLEAN'",
            JsonKind::Array => "= 'ARRAY'",
        });
        Ok(())
    }

    fn write_json_element_kind_value(
        &self,
        c: &mut Converter,
        iter_var: &str,
        kind: JsonKind,
    ) -> R {
        c.w(&format!("JSON_UNQUOTE({iter_var}.`$value`)"));
        if kind == JsonKind::Number {
            c.w(" + 0");
        }
        Ok(())
    }

    /// `JSON_UNQUOTE(r.`$value`) = 'true'`: the text of a JSON boolean.
    fn write_json_element_bool_comparison(
        &self,
        c: &mut Converter,
        iter_var: &str,
        sql_op: &str,
        value: bool,
    ) -> R {
        c.w(&format!(
            "JSON_UNQUOTE({iter_var}.`$value`) {sql_op} '{value}'"
        ));
        Ok(())
    }

    /// `JSON_TABLE` gives SQL NULL for a JSON null element.
    fn write_json_element_null_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
        _is_jsonb: bool,
    ) -> R {
        c.w(&format!("{iter_var}.`$value` IS NULL"));
        Ok(())
    }

    fn write_json_array_elements(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        _as_text: bool,
        x: F,
    ) -> R {
        c.w("JSON_TABLE(");
        x(c)?;
        c.w(", '$[*]' COLUMNS(`$value` TEXT PATH '$'))");
        Ok(())
    }

    fn write_json_array_length(&self, c: &mut Converter, x: F, _is_jsonb: bool) -> R {
        c.w("JSON_LENGTH(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_object_test(
        &self,
        c: &mut Converter,
        base: F,
        parents: &[Step],
        _is_jsonb: bool,
    ) -> R {
        c.w("JSON_TYPE(");
        if parents.is_empty() {
            base(c)?;
        } else {
            self.write_json_path_as_json(c, base, parents)?;
        }
        c.w(") = 'OBJECT'");
        Ok(())
    }

    fn write_json_null_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        _is_jsonb: bool,
    ) -> R {
        c.w("JSON_TYPE(");
        self.write_json_path_as_json(c, base, keys)?;
        c.w(") = 'NULL'");
        Ok(())
    }

    fn json_type_names(&self) -> Option<(&'static str, &'static str)> {
        Some(("ARRAY", "OBJECT"))
    }

    /// `'q' MEMBER OF(JSON_KEYS(X))`: `JSON_KEYS` gives the keys as they
    /// are, and a path built from the key would read another step.
    fn write_json_key_membership(&self, c: &mut Converter, elem: F, value: F) -> R {
        elem(c)?;
        c.w(" MEMBER OF(JSON_KEYS(");
        value(c)?;
        c.w("))");
        Ok(())
    }

    fn json_column_membership_is_null_safe(&self) -> bool {
        true
    }

    fn json_array_membership_is_null_safe(&self) -> bool {
        true
    }

    fn any_of_subquery_needs_truth_test(&self) -> bool {
        // 8.0 and 8.4 turn TRUE IN (SELECT ... FROM JSON_TABLE(outer.col ...))
        // into a semijoin that loses the correlation.
        true
    }

    fn write_json_array_membership(
        &self,
        c: &mut Converter,
        _json_func: &str,
        elem: F,
        array: F,
    ) -> R {
        self.write_array_membership(c, elem, array)
    }

    fn write_nested_json_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        self.write_array_membership(c, elem, array)
    }

    /// `JSON_OVERLAPS(JSON_ARRAY(v), X)`, which compares JSON values, a
    /// NULL `v` with a JSON null.
    fn write_typed_json_array_membership(
        &self,
        c: &mut Converter,
        _sought: Sought,
        _is_jsonb: bool,
        elem: F,
        array: F,
    ) -> R {
        c.w("JSON_OVERLAPS(JSON_ARRAY(");
        elem(c)?;
        c.w("), ");
        array(c)?;
        c.w(")");
        Ok(())
    }

    fn supports_duration_values(&self) -> bool {
        // INTERVAL 10 SECOND > INTERVAL 9 SECOND is a syntax error, and
        // updated_at - created_at is a number made of the digits of each value.
        false
    }

    fn write_duration(&self, c: &mut Converter, value: i128, unit: &str) {
        // No MILLISECOND unit (INTERVAL 100 MILLISECOND is a syntax error on
        // 8.0 and 8.4): milliseconds are written in microseconds (SPEC.md,
        // "Durations").
        if unit == "MILLISECOND" {
            c.w(&format!("INTERVAL {} MICROSECOND", value * 1000));
        } else {
            c.w(&format!("INTERVAL {value} {unit}"));
        }
    }

    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R {
        // No AT TIME ZONE: CONVERT_TZ from UTC.
        let mut tz = tz;
        let mut local = |c: &mut Converter| -> R {
            match tz.as_mut() {
                None => x(c),
                Some(tz) => {
                    c.w("CONVERT_TZ(");
                    x(c)?;
                    c.w(", '+00:00', ");
                    tz(c)?;
                    c.w(")");
                    Ok(())
                }
            }
        };
        match part {
            "DOW" => {
                c.w("DAYOFWEEK(");
                local(c)?;
                c.w(") - 1");
            }
            "DOY" => {
                c.w("DAYOFYEAR(");
                local(c)?;
                c.w(")");
            }
            "MILLISECONDS" => {
                c.w("EXTRACT(MICROSECOND FROM ");
                local(c)?;
                c.w(") DIV 1000");
            }
            _ => {
                c.w(&format!("EXTRACT({part} FROM "));
                local(c)?;
                c.w(")");
            }
        }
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

    fn write_split(&self, _c: &mut Converter, _s: F, _delim: F) -> R {
        Err(no_split())
    }

    fn write_split_with_limit(&self, _c: &mut Converter, _s: F, _delim: F, _limit: i64) -> R {
        Err(no_split())
    }

    fn write_split_short(&self, _c: &mut Converter, _s: F, _limit: i64) -> R {
        Err(no_split())
    }

    fn write_join(&self, _c: &mut Converter, _array: F, _delim: F) -> R {
        // JSON_UNQUOTE(list) is the JSON text of the list and ignores the
        // delimiter; GROUP_CONCAT over JSON_TABLE truncates at
        // group_concat_max_len. The suite does not settle a form
        // (strings/join, `unsupported: mysql`).
        Err(Error::UnsupportedDialectFeature(
            "join() is not supported by MySQL: it has no function that joins the elements of a JSON array"
                .into(),
        ))
    }

    fn write_format(
        &self,
        _c: &mut Converter,
        _fmt: &str,
        _n_args: usize,
        _arg: &mut dyn FnMut(&mut Converter, usize) -> R,
    ) -> R {
        Err(Error::UnsupportedDialectFeature(
            "format() is not supported by MySQL".into(),
        ))
    }

    fn write_unnest(&self, c: &mut Converter, source: F) -> R {
        c.w("JSON_TABLE(");
        source(c)?;
        c.w(", '$[*]' COLUMNS(`$value` TEXT PATH '$'))");
        Ok(())
    }

    fn write_json_array_comprehension_source(
        &self,
        c: &mut Converter,
        array: &mut dyn FnMut(&mut Converter, bool) -> R,
        iter_var: &str,
        _is_jsonb: bool,
        elements_as_json: bool,
    ) -> R {
        // A TEXT column is NULL for an element that is an object, so an array
        // of objects gives a JSON column.
        if !elements_as_json {
            return self.write_comprehension_source(
                c,
                &mut |c: &mut Converter| array(c, false),
                iter_var,
            );
        }
        c.w("JSON_TABLE(");
        array(c, false)?;
        c.w(&format!(
            ", '$[*]' COLUMNS(`$value` JSON PATH '$')) AS {iter_var}"
        ));
        Ok(())
    }

    fn write_comprehension_element(&self, c: &mut Converter, iter_var: &str) {
        c.w(iter_var);
        // The column of JSON_TABLE is `$value`, which no name of CEL can
        // be; a derived table of map()/filter() names its own `value`
        // (SPEC.md, "Columns of a loop source").
        c.w(if c.is_derived_table_var(iter_var) {
            ".value"
        } else {
            ".`$value`"
        });
    }

    fn write_json_element_as_text(&self, c: &mut Converter, iter_var: &str) -> bool {
        c.w(&format!("JSON_UNQUOTE({iter_var}.`$value`)"));
        true
    }

    fn comprehension_result_as_derived_table(&self) -> bool {
        true
    }

    fn write_comprehension_exists(&self, c: &mut Converter, body: F) -> R {
        // Not EXISTS: MySQL 8.x turns a correlated EXISTS into a semijoin and
        // loses the correlation to JSON_TABLE.
        c.w("(SELECT COUNT(*) FROM ");
        body(c)?;
        c.w(") > 0");
        Ok(())
    }

    fn write_comprehension_not_exists(&self, c: &mut Converter, body: F) -> R {
        c.w("(SELECT COUNT(*) FROM ");
        body(c)?;
        c.w(") = 0");
        Ok(())
    }

    fn write_array_subquery_open(&self, c: &mut Converter) {
        c.w("(SELECT JSON_ARRAYAGG(");
    }

    fn write_array_subquery_expr_close(&self, c: &mut Converter) {
        c.w(")");
    }

    fn convert_regex(&self, re2: &str) -> Result<(String, bool), Error> {
        util::convert_re2_to_native(re2, util::BraceMode::CountOnly, true)
    }

    fn write_struct_open(&self, c: &mut Converter) {
        c.w("ROW(");
    }

    fn max_identifier_length(&self) -> usize {
        64
    }

    /// MySQL's limit for an alias, as documented (Identifier Length Limits).
    fn max_alias_length(&self) -> usize {
        256
    }

    /// MySQL: 64 characters (Reference Manual, "Identifier Length Limits").
    fn max_column_name_length(&self) -> usize {
        64
    }

    fn reserved_words(&self) -> (&'static [&'static str], &'static str) {
        (RESERVED, "MySQL")
    }

    fn validate_field_name(&self, name: &str) -> R {
        util::validate_sql_field_name(name, RESERVED, "MySQL", self.max_column_name_length())
    }

    fn supports_native_arrays(&self) -> bool {
        false
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}
