//! BigQuery (GoogleSQL).

use super::{DateKind, F, R, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::reserved;
use crate::util;

/// BigQuery's GoogleSQL, with `@p1` placeholders and native arrays.
pub(crate) struct BigQuery;

/// SPEC.md's reserved words for the dialect (appendix "Reserved words").
const RESERVED: &[&str] = reserved::BIGQUERY;

/// A JSON path key inside a BigQuery string literal.
fn escape_key(key: &str) -> String {
    key.replace('\\', "\\\\").replace('\'', "\\'")
}

/// The keys as the body of a path string after `$.`, a list index step
/// appended as it is (`rows[0].a`).
fn json_path(keys: &[String]) -> String {
    let mut path = String::from("$");
    for k in keys {
        if crate::util::step_index(k).is_none() {
            path.push('.');
        }
        path.push_str(&escape_key(k));
    }
    path
}

/// Whether a path holds a list index: it is written as one path string.
fn has_index_step(keys: &[String]) -> bool {
    keys.iter().any(|k| crate::util::step_index(k).is_some())
}

/// The BigQuery type of an element type name, for `ARRAY<T>[]`.
fn normalize_type(type_name: &str) -> String {
    if crate::schema::is_text_type(type_name) {
        return "STRING".to_string();
    }
    match type_name.to_ascii_lowercase().as_str() {
        "text" | "string" | "varchar" => "STRING",
        "int" | "integer" | "bigint" | "int64" => "INT64",
        "double" | "float" | "real" | "float64" => "FLOAT64",
        "boolean" | "bool" => "BOOL",
        "bytes" | "bytea" | "blob" => "BYTES",
        _ => return type_name.to_ascii_uppercase(),
    }
    .to_string()
}

impl SqlDialect for BigQuery {
    fn int_division_operator(&self) -> Option<&'static str> {
        // / is a FLOAT64; DIV(a, b) truncates.
        None
    }

    fn display_name(&self) -> &'static str {
        "BigQuery"
    }

    fn as_dyn(&self) -> &dyn SqlDialect {
        self
    }

    fn write_string_literal(&self, c: &mut Converter, value: &str) {
        // A backslash escapes, and a quoted string holds no raw newline.
        let escaped = value
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        c.w("'");
        c.w(&escaped);
        c.w("'");
    }

    fn write_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        c.w("b\"");
        for b in value {
            c.w(&format!("\\{b:03o}"));
        }
        c.w("\"");
    }

    fn write_param_placeholder(&self, c: &mut Converter, index: usize) {
        c.w(&format!("@p{index}"));
    }

    fn write_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        case_insensitive: bool,
    ) -> R {
        c.w("REGEXP_CONTAINS(");
        target(c)?;
        c.w(", ");
        if case_insensitive {
            self.write_string_literal(c, &format!("(?i){pattern}"));
        } else {
            self.write_string_literal(c, pattern);
        }
        c.w(")");
        Ok(())
    }

    fn write_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        c.w("REGEXP_CONTAINS(");
        target(c)?;
        c.w(", ");
        pattern(c)?;
        c.w(")");
        Ok(())
    }

    fn write_like_escape(&self, _c: &mut Converter) {
        // The backslash is LIKE's escape already.
    }

    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        elem(c)?;
        c.w(" IN UNNEST(");
        array(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_array_in_concat(
        &self,
        c: &mut Converter,
        array: F,
        _is_jsonb: bool,
        number: Option<&str>,
        _column: bool,
    ) -> R {
        let cast = number.map(|t| match t {
            "double" => "FLOAT64",
            "uint" => "NUMERIC",
            _ => "INT64",
        });
        if let Some(t) = cast {
            c.w("ARRAY(SELECT CAST(e AS ");
            c.w(t);
            c.w(") FROM UNNEST(");
        }
        c.w("JSON_VALUE_ARRAY(");
        array(c)?;
        c.w(")");
        if cast.is_some() {
            c.w(") AS e)");
        }
        Ok(())
    }

    fn supports_lists_of_lists(&self) -> bool {
        false
    }

    fn concat_membership_needs_guard(&self) -> bool {
        true
    }

    fn json_uint_type(&self) -> Option<&'static str> {
        Some("NUMERIC")
    }

    fn write_uint_literal(&self, c: &mut Converter, value: u64) {
        // An INT64 literal stops at 2^63 - 1.
        if i64::try_from(value).is_ok() {
            c.w(&value.to_string());
        } else {
            c.w(&format!("NUMERIC '{value}'"));
        }
    }

    fn type_name(&self, cel_type: &str) -> String {
        match cel_type {
            "bool" => "BOOL",
            "bytes" => "BYTES",
            "double" => "FLOAT64",
            "int" | "uint" => "INT64",
            "string" => "STRING",
            "timestamp" => "TIMESTAMP",
            other => return other.to_ascii_uppercase(),
        }
        .to_string()
    }

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS FLOAT64)");
        Ok(())
    }

    fn write_json_number(&self, c: &mut Converter, access: F) -> R {
        self.write_cast_to_numeric(c, access)
    }

    fn write_epoch_extract(&self, c: &mut Converter, x: F) -> R {
        c.w("UNIX_SECONDS(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_timestamp_cast(&self, c: &mut Converter, x: F) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS TIMESTAMP)");
        Ok(())
    }

    fn write_timestamp_from_unix_seconds(&self, c: &mut Converter, n: F) -> R {
        // GoogleSQL has no cast from INT64 to TIMESTAMP.
        c.w("TIMESTAMP_SECONDS(");
        n(c)?;
        c.w(")");
        Ok(())
    }

    fn write_array_literal_open(&self, c: &mut Converter) {
        c.w("[");
    }

    fn write_array_literal_close(&self, c: &mut Converter) {
        c.w("]");
    }

    fn json_array_membership_needs_coalesce(&self) -> bool {
        true
    }

    fn list_columns_can_be_null(&self) -> bool {
        // A NULL written to an ARRAY column is read back as an empty array.
        false
    }

    fn write_array_length(&self, c: &mut Converter, _dimension: u32, x: F) -> R {
        c.w("ARRAY_LENGTH(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_list_index(&self, c: &mut Converter, array: F, index: F) -> R {
        array(c)?;
        c.w("[SAFE_OFFSET(");
        index(c)?;
        c.w(")]");
        Ok(())
    }

    fn write_list_index_const(&self, c: &mut Converter, array: F, index: i64) -> R {
        array(c)?;
        c.w(&format!("[SAFE_OFFSET({index})]"));
        Ok(())
    }

    fn write_empty_typed_array(&self, c: &mut Converter, type_name: &str) {
        c.w(&format!("ARRAY<{}>[]", normalize_type(type_name)));
    }

    fn write_json_root_index(&self, c: &mut Converter, base: F, index: i64) -> R {
        c.w("JSON_VALUE(");
        base(c)?;
        c.w(&format!(", '$[{index}]')"));
        Ok(())
    }

    /// `JSON_VALUE(x, '$.a.labels[0]')`: the keys and the index are one
    /// path (SPEC.md, "JSON key chains", a list index after a chain).
    fn write_json_path_index(&self, c: &mut Converter, base: F, keys: &[String], index: i64) -> R {
        if keys.is_empty() {
            return self.write_json_root_index(c, base, index);
        }
        let path = json_path(keys);
        c.w("JSON_VALUE(");
        base(c)?;
        c.w(&format!(", '{path}[{index}]')"));
        Ok(())
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &str,
        is_final: bool,
    ) -> R {
        c.w(if is_final {
            "JSON_VALUE("
        } else {
            "JSON_QUERY("
        });
        base(c)?;
        match crate::util::step_index(field) {
            Some(_) => c.w(&format!(", '${}')", escape_key(field))),
            None => c.w(&format!(", '$.{}')", escape_key(field))),
        }
        Ok(())
    }

    /// A path with a list index in it is one path, `JSON_VALUE(x,
    /// '$.rows[0].a.b')`, as `JSON_VALUE(x, '$.labels[0]')` is; keys alone
    /// are one `JSON_QUERY` each (SPEC.md, "JSON key chains", "A chain after
    /// a list index").
    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[String]) -> R {
        if !has_index_step(keys) {
            return self.json_path_steps(c, base, keys, true);
        }
        c.w("JSON_VALUE(");
        base(c)?;
        c.w(&format!(", '{}')", json_path(keys)));
        Ok(())
    }

    fn write_json_path_as_json(&self, c: &mut Converter, base: F, keys: &[String]) -> R {
        if !has_index_step(keys) {
            return self.json_path_steps(c, base, keys, false);
        }
        c.w("JSON_QUERY(");
        base(c)?;
        c.w(&format!(", '{}')", json_path(keys)));
        Ok(())
    }

    fn write_json_existence(&self, c: &mut Converter, is_jsonb: bool, field: &str, base: F) -> R {
        self.write_json_path_existence(c, is_jsonb, base, &[field.to_string()])
    }

    /// `JSON_QUERY(x, '$.a.b') IS NOT NULL`: on a JSON value JSON_QUERY gives
    /// the JSON value null for a key whose value is JSON null, and SQL NULL
    /// only for a missing key; JSON_VALUE gives SQL NULL for both, and for an
    /// object or array (SPEC.md "has() on BigQuery and Spark").
    fn write_json_path_existence(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[String],
    ) -> R {
        let path = json_path(keys);
        c.w("JSON_QUERY(");
        base(c)?;
        c.w(&format!(", '{path}') IS NOT NULL"));
        Ok(())
    }

    fn write_json_array_elements(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        _as_text: bool,
        x: F,
    ) -> R {
        c.w("UNNEST(JSON_QUERY_ARRAY(");
        x(c)?;
        c.w("))");
        Ok(())
    }

    fn write_json_array_length(&self, c: &mut Converter, x: F, _is_jsonb: bool) -> R {
        c.w("ARRAY_LENGTH(JSON_QUERY_ARRAY(");
        x(c)?;
        c.w("))");
        Ok(())
    }

    fn write_json_object_test(
        &self,
        c: &mut Converter,
        base: F,
        parents: &[String],
        _is_jsonb: bool,
    ) -> R {
        c.w("JSON_TYPE(");
        if parents.is_empty() {
            base(c)?;
        } else {
            self.write_json_path_as_json(c, base, parents)?;
        }
        c.w(") = 'object'");
        Ok(())
    }

    fn write_json_null_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[String],
        _is_jsonb: bool,
    ) -> R {
        c.w("JSON_TYPE(");
        self.write_json_path_as_json(c, base, keys)?;
        c.w(") = 'null'");
        Ok(())
    }

    fn write_json_root_index_null_test(&self, c: &mut Converter, base: F, index: i64) -> R {
        c.w("JSON_TYPE(JSON_QUERY(");
        base(c)?;
        c.w(&format!(", '$[{index}]')) = 'null'"));
        Ok(())
    }

    fn write_json_array_membership(
        &self,
        c: &mut Converter,
        _json_func: &str,
        elem: F,
        array: F,
    ) -> R {
        self.write_nested_json_array_membership(c, elem, array)
    }

    fn write_nested_json_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        elem(c)?;
        c.w(" IN UNNEST(JSON_VALUE_ARRAY(");
        array(c)?;
        c.w("))");
        Ok(())
    }

    fn duration_total_takes_bare_operand(&self) -> bool {
        false
    }

    fn write_duration_total(&self, c: &mut Converter, d: F, micros: u64) -> R {
        c.w("DIV(UNIX_MICROS(TIMESTAMP_MICROS(0) + ");
        d(c)?;
        c.w(&format!("), {micros})"));
        Ok(())
    }

    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R {
        // DAYOFWEEK is 1 for Sunday; CEL's is 0.
        let day_of_week = part == "DOW";
        let part = match part {
            "DOW" => "DAYOFWEEK",
            "DOY" => "DAYOFYEAR",
            "MILLISECONDS" => "MILLISECOND",
            other => other,
        };
        if day_of_week {
            c.w("(");
        }
        c.w(&format!("EXTRACT({part} FROM "));
        x(c)?;
        if let Some(tz) = tz {
            c.w(" AT TIME ZONE ");
            tz(c)?;
        }
        c.w(")");
        if day_of_week {
            c.w(" - 1)");
        }
        Ok(())
    }

    fn write_timestamp_arithmetic(&self, c: &mut Converter, op: &str, ts: F, dur: F) -> R {
        c.w(if op == "+" {
            "TIMESTAMP_ADD("
        } else {
            "TIMESTAMP_SUB("
        });
        ts(c)?;
        c.w(", ");
        dur(c)?;
        c.w(")");
        Ok(())
    }

    fn write_date_arithmetic(&self, c: &mut Converter, op: &str, date: F, dur: F) -> R {
        // TIMESTAMP_ADD takes only a TIMESTAMP; DATE and DATETIME take + and -.
        date(c)?;
        c.w(&format!(" {op} "));
        dur(c)
    }

    fn write_timestamp_interval_arithmetic(
        &self,
        c: &mut Converter,
        op: &str,
        ts: F,
        interval: F,
    ) -> R {
        // TIMESTAMP + INTERVAL and TIMESTAMP - INTERVAL are operators of their
        // own (SPEC.md, "Intervals").
        ts(c)?;
        c.w(&format!(" {op} "));
        interval(c)
    }

    fn write_temporal_arithmetic(
        &self,
        c: &mut Converter,
        op: &str,
        kind: DateKind,
        value: F,
        dur: F,
    ) -> R {
        match kind {
            DateKind::Date | DateKind::DateTime => self.write_date_arithmetic(c, op, value, dur),
            DateKind::Timestamp => self.write_timestamp_arithmetic(c, op, value, dur),
            DateKind::Time => {
                c.w(if op == "+" { "TIME_ADD(" } else { "TIME_SUB(" });
                value(c)?;
                c.w(", ");
                dur(c)?;
                c.w(")");
                Ok(())
            }
        }
    }

    fn write_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R {
        c.w("STRPOS(");
        haystack(c)?;
        c.w(", ");
        needle(c)?;
        c.w(") > 0");
        Ok(())
    }

    fn write_string_position(&self, c: &mut Converter, needle: F, haystack: F) -> R {
        c.w("STRPOS(");
        haystack(c)?;
        c.w(", ");
        needle(c)?;
        c.w(")");
        Ok(())
    }

    fn write_split(&self, c: &mut Converter, s: F, delim: F) -> R {
        c.w("SPLIT(");
        s(c)?;
        c.w(", ");
        delim(c)?;
        c.w(")");
        Ok(())
    }

    fn write_split_with_limit(&self, c: &mut Converter, s: F, delim: F, limit: i64) -> R {
        // SPLIT has no limit: keep the first limit - 1 pieces and join the
        // rest back with the delimiter.
        c.w("CASE WHEN ARRAY_LENGTH(");
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!(") > {limit} THEN ARRAY_CONCAT(ARRAY_SLICE("));
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!(
            ", 0, {}), [ARRAY_TO_STRING(ARRAY_SLICE(",
            limit - 2
        ));
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!(", {}, -1), ", limit - 1));
        delim(c)?;
        c.w(")]) ELSE ");
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(" END");
        Ok(())
    }

    fn write_join(&self, c: &mut Converter, array: F, delim: F) -> R {
        c.w("ARRAY_TO_STRING(");
        array(c)?;
        c.w(", ");
        delim(c)?;
        c.w(")");
        Ok(())
    }

    fn write_format(
        &self,
        c: &mut Converter,
        fmt: &str,
        n_args: usize,
        arg: &mut dyn FnMut(&mut Converter, usize) -> R,
    ) -> R {
        c.w("FORMAT(");
        self.write_string_literal(c, fmt);
        for i in 0..n_args {
            c.w(", ");
            arg(c, i)?;
        }
        c.w(")");
        Ok(())
    }

    fn write_unnest(&self, c: &mut Converter, source: F) -> R {
        c.w("UNNEST(");
        source(c)?;
        c.w(")");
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
        let func = if elements_as_json {
            "JSON_QUERY_ARRAY"
        } else {
            "JSON_VALUE_ARRAY"
        };
        c.w(&format!("UNNEST({func}("));
        array(c, true)?;
        c.w(&format!(")) AS {iter_var}"));
        Ok(())
    }

    fn write_array_subquery_open(&self, c: &mut Converter) {
        c.w("ARRAY(SELECT ");
    }

    fn write_array_subquery_expr_close(&self, _c: &mut Converter) {}

    fn convert_regex(&self, re2: &str) -> Result<(String, bool), Error> {
        util::convert_re2_to_native(re2, util::BraceMode::Literal, false)
    }

    fn write_struct_open(&self, c: &mut Converter) {
        c.w("STRUCT(");
    }

    fn max_identifier_length(&self) -> usize {
        300
    }

    /// BigQuery: 300 characters (GoogleSQL, "Column names").
    fn max_column_name_length(&self) -> usize {
        300
    }

    fn reserved_words(&self) -> (&'static [&'static str], &'static str) {
        (RESERVED, "BigQuery")
    }

    fn validate_field_name(&self, name: &str) -> R {
        util::validate_sql_field_name(name, RESERVED, "BigQuery", self.max_column_name_length())
    }

    fn supports_native_arrays(&self) -> bool {
        true
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}
