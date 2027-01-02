//! DuckDB.

use super::{F, JsonKind, R, Sought, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::path::Step;
use crate::reserved;
use crate::util;

/// DuckDB 1.4 to 2.0, with native lists.
pub(crate) struct DuckDb;

/// SPEC.md's reserved words for the dialect (appendix "Reserved words").
const RESERVED: &[&str] = reserved::DUCKDB;

fn quote_key(key: &str) -> String {
    format!("'{}'", key.replace('\'', "''"))
}

impl SqlDialect for DuckDb {
    fn int_division_operator(&self) -> Option<&'static str> {
        // / of two ints is a DOUBLE; // truncates, exactly beyond 2^53.
        Some("//")
    }

    fn display_name(&self) -> &'static str {
        "DuckDB"
    }

    fn as_dyn(&self) -> &dyn SqlDialect {
        self
    }

    fn write_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        // A string cast to BLOB reads \xHH as one byte; every byte is escaped.
        c.w("'");
        for b in value {
            c.w(&format!("\\x{b:02X}"));
        }
        c.w("'");
    }

    fn write_typed_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        self.write_bytes_literal(c, value);
        c.w("::BLOB");
    }

    fn write_bytes_length(&self, c: &mut Converter, x: F) -> R {
        // No LENGTH for BLOB.
        c.w("octet_length(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_param_placeholder(&self, c: &mut Converter, index: usize) {
        c.w(&format!("${index}"));
    }

    fn write_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        case_insensitive: bool,
    ) -> R {
        c.w("regexp_matches(");
        target(c)?;
        c.w(", ");
        self.write_string_literal(c, pattern);
        if case_insensitive {
            c.w(", 'i'");
        }
        c.w(")");
        Ok(())
    }

    fn write_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        // ~ matches the whole string before 2.0; regexp_matches finds it.
        c.w("regexp_matches(");
        target(c)?;
        c.w(", ");
        pattern(c)?;
        c.w(")");
        Ok(())
    }

    fn write_like_escape(&self, c: &mut Converter) {
        c.w(" ESCAPE '\\'");
    }

    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        elem(c)?;
        c.w(" = ANY(");
        array(c)?;
        c.w(")");
        Ok(())
    }

    fn write_duration_total(&self, c: &mut Converter, d: F, micros: u64) -> R {
        // EXTRACT(EPOCH ...) is a DOUBLE and loses the last digit of a
        // fraction; epoch_us() is a BIGINT, and // truncates it (SPEC.md,
        // "Duration accessors").
        c.w("epoch_us(");
        d(c)?;
        c.w(&format!(") // {micros}"));
        Ok(())
    }

    fn write_json_array_in_concat(
        &self,
        c: &mut Converter,
        array: F,
        is_jsonb: bool,
        number: Option<&str>,
        column: bool,
    ) -> R {
        // NULL for a NULL value, as the comprehension source reads it; a
        // path in parentheses as an operand of || (SPEC.md, "JSON lists").
        if !column {
            c.w("(");
        }
        self.write_typed_json_array(c, array, is_jsonb, number.unwrap_or("string"))?;
        if !column {
            c.w(")");
        }
        Ok(())
    }

    fn write_typed_json_array(
        &self,
        c: &mut Converter,
        array: F,
        _is_jsonb: bool,
        number: &str,
    ) -> R {
        c.w("CAST(");
        array(c)?;
        c.w(match number {
            "int" => " AS BIGINT[])",
            "uint" => " AS UBIGINT[])",
            "double" => " AS DOUBLE[])",
            _ => " AS VARCHAR[])",
        });
        Ok(())
    }

    fn guards_built_list_concat_operand(&self) -> bool {
        true
    }

    fn concat_membership_needs_guard(&self) -> bool {
        true
    }

    fn json_uint_type(&self) -> Option<&'static str> {
        Some("UBIGINT")
    }

    fn type_name(&self, cel_type: &str) -> String {
        match cel_type {
            "bool" => "BOOLEAN",
            "bytes" => "BLOB",
            "double" => "DOUBLE",
            "int" => "BIGINT",
            "uint" => "UBIGINT",
            "string" => "VARCHAR",
            "timestamp" => "TIMESTAMPTZ",
            other => return other.to_ascii_uppercase(),
        }
        .to_string()
    }

    fn write_json_number(&self, c: &mut Converter, access: F) -> R {
        // A chain is in parentheses already, which serve the cast:
        // (nums_doc->'nums'->>0)::DOUBLE (SPEC.md, "JSON lists").
        let start = c.len();
        access(c)?;
        let written = c.take_from(start);
        if util::is_single_paren_group(&written) {
            c.w(&written);
        } else {
            c.w("(");
            c.w(&written);
            c.w(")");
        }
        c.w("::DOUBLE");
        Ok(())
    }

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R {
        x(c)?;
        c.w("::DOUBLE");
        Ok(())
    }

    fn write_epoch_extract(&self, c: &mut Converter, x: F) -> R {
        c.w("EXTRACT(EPOCH FROM ");
        x(c)?;
        c.w(")::BIGINT");
        Ok(())
    }

    fn write_timestamp_cast(&self, c: &mut Converter, x: F) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS TIMESTAMPTZ)");
        Ok(())
    }

    fn write_timestamp_from_unix_seconds(&self, c: &mut Converter, n: F) -> R {
        c.w("to_timestamp(");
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

    fn list_column_membership_needs_guard(&self) -> bool {
        // x = ANY(NULL) is false.
        true
    }

    fn write_array_length(&self, c: &mut Converter, _dimension: u32, x: F) -> R {
        c.w("COALESCE(array_length(");
        x(c)?;
        c.w("), 0)");
        Ok(())
    }

    fn write_split_length(&self, c: &mut Converter, split: F) -> R {
        c.w("array_length(");
        split(c)?;
        c.w(")");
        Ok(())
    }

    fn write_list_index(&self, c: &mut Converter, array: F, index: F) -> R {
        array(c)?;
        c.w("[");
        index(c)?;
        c.w(" + 1]");
        Ok(())
    }

    fn write_list_index_const(&self, c: &mut Converter, array: F, index: i64) -> R {
        array(c)?;
        c.w(&format!("[{}]", index + 1));
        Ok(())
    }

    fn write_empty_typed_array(&self, c: &mut Converter, type_name: &str) {
        c.w(&format!("[]::{type_name}[]"));
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &Step,
        is_final: bool,
    ) -> R {
        base(c)?;
        c.w(if is_final { "->>" } else { "->" });
        // A list index is a number: tree->'rows'->0; a computed one in
        // parentheses, tree->'rows'->(K).
        match field {
            Step::Key(k) => c.w(&quote_key(k)),
            Step::Index(i) => c.w(&i.to_string()),
            Step::Computed(e) => {
                c.w("(");
                c.write_computed_index(e)?;
                c.w(")");
            }
            Step::Nothing => {
                return Err(Error::InvalidArguments(
                    "a list index that reads nothing has no path".into(),
                ));
            }
        }
        Ok(())
    }

    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        if crate::path::reads_nothing(keys) {
            c.w("NULL");
            return Ok(());
        }
        // 2.0 parses a->'k'->>'j' = 'v' as a->('k'->>('j' = 'v')): a chain of
        // more than one step is parenthesized.
        if keys.len() == 1 {
            return self.json_path_steps(c, base, keys, true);
        }
        c.w("(");
        self.json_path_steps(c, base, keys, true)?;
        c.w(")");
        Ok(())
    }

    fn write_json_path_as_json(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        if crate::path::reads_nothing(keys) {
            c.w("NULL");
            return Ok(());
        }
        if keys.len() == 1 {
            return self.json_path_steps(c, base, keys, false);
        }
        c.w("(");
        self.json_path_steps(c, base, keys, false)?;
        c.w(")");
        Ok(())
    }

    fn json_comparison_operand_needs_parentheses(&self) -> bool {
        // Before 2.0, -> and ->> bind more loosely than an operator to their
        // left (SPEC.md, "JSON access on DuckDB").
        true
    }

    fn write_json_existence(&self, c: &mut Converter, _is_jsonb: bool, field: &str, base: F) -> R {
        c.w("json_exists(");
        base(c)?;
        c.w(&format!(", '$.{}')", field.replace('\'', "''")));
        Ok(())
    }

    fn write_json_path_existence(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[Step],
    ) -> R {
        c.w("json_exists(");
        base(c)?;
        c.w(", ");
        crate::path::write_quoted_path(c, keys, crate::path::Concat::Pipes)?;
        c.w(")");
        Ok(())
    }

    /// `EXISTS (... WHERE CASE WHEN <number> THEN <value> = v ELSE FALSE
    /// END)` for a number, and `json_type("$value") IN ('VARCHAR', 'NULL')
    /// AND json_extract_string("$value", '$') IS NOT DISTINCT FROM v` for a
    /// column, since `json_extract_string` gives a number or a bool as its
    /// text.
    fn write_typed_json_array_membership(
        &self,
        c: &mut Converter,
        sought: Sought,
        is_jsonb: bool,
        elem: F,
        array: F,
    ) -> R {
        c.w("EXISTS (SELECT 1 FROM (SELECT value AS \"$value\" FROM json_each(");
        array(c)?;
        c.w(")) WHERE ");
        if matches!(sought, Sought::Number | Sought::NumberColumn) {
            c.w("CASE WHEN ");
            self.write_json_element_kind_test(c, "\"$value\"", is_jsonb, JsonKind::Number)?;
            c.w(" THEN ");
            self.write_json_element_kind_value(c, "\"$value\"", JsonKind::Number)?;
            c.w(" = ");
            elem(c)?;
            // A number column's NULL is CEL's null, found as a JSON null.
            if sought == Sought::NumberColumn {
                c.w(" WHEN json_type(\"$value\") = 'NULL' THEN ");
                elem(c)?;
                c.w(" IS NULL");
            }
            c.w(" ELSE FALSE END)");
            return Ok(());
        }
        c.w("json_type(\"$value\") IN ('VARCHAR', 'NULL') AND json_extract_string(\"$value\", '$') IS NOT DISTINCT FROM ");
        elem(c)?;
        c.w(")");
        Ok(())
    }

    fn json_kind_type_test(&self, kind: JsonKind) -> Option<&'static str> {
        Some(match kind {
            JsonKind::Number => " IN ('BIGINT', 'UBIGINT', 'DOUBLE')",
            JsonKind::String => " = 'VARCHAR'",
            JsonKind::Bool => " = 'BOOLEAN'",
            JsonKind::Array => " = 'ARRAY'",
        })
    }

    /// `list_contains(json_keys(X), NULL)` is false in an empty list on
    /// 2.0.1 (NULL on 1.4.5, 1.5.6 and 2.0.0): a value sought that may fail
    /// is tested in the guard (SPEC.md, "A value sought that is not a string
    /// literal").
    fn json_key_membership_is_null_safe(&self) -> bool {
        true
    }

    fn write_json_element_kind_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
        _is_jsonb: bool,
        kind: JsonKind,
    ) -> R {
        c.w(&format!("json_type({iter_var}) "));
        c.w(match kind {
            JsonKind::Number => "IN ('BIGINT', 'UBIGINT', 'DOUBLE')",
            JsonKind::String => "= 'VARCHAR'",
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
        c.w(&format!("({iter_var}->>'$')"));
        match kind {
            JsonKind::Number => c.w("::DOUBLE"),
            JsonKind::Bool => c.w("::BOOLEAN"),
            JsonKind::String | JsonKind::Array => {}
        }
        Ok(())
    }

    /// `CAST(... AS JSON[])` gives SQL NULL for a JSON null element.
    fn write_json_element_null_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
        _is_jsonb: bool,
    ) -> R {
        c.w(&format!("{iter_var} IS NULL"));
        Ok(())
    }

    fn write_json_array_elements(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        _as_text: bool,
        x: F,
    ) -> R {
        c.w("json_each(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_array_length(&self, c: &mut Converter, x: F, _is_jsonb: bool) -> R {
        c.w("json_array_length(");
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
        c.w("json_type(");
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
        c.w("json_type(");
        self.write_json_path_as_json(c, base, keys)?;
        c.w(") = 'NULL'");
        Ok(())
    }

    fn write_json_number_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        _is_jsonb: bool,
    ) -> Result<bool, Error> {
        c.w("json_type(");
        self.write_json_path_as_json(c, base, keys)?;
        c.w(") IN ('BIGINT', 'UBIGINT', 'DOUBLE')");
        Ok(true)
    }

    fn write_json_element_as_text(&self, c: &mut Converter, iter_var: &str) -> bool {
        c.w(&format!("json_extract_string({iter_var}, '$')"));
        true
    }

    fn json_type_names(&self) -> Option<(&'static str, &'static str)> {
        Some(("ARRAY", "OBJECT"))
    }

    fn write_json_type_of(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        _base: F,
        _keys: &[Step],
        value: F,
    ) -> R {
        c.w("json_type(");
        value(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_key_membership(&self, c: &mut Converter, elem: F, value: F) -> R {
        c.w("list_contains(json_keys(");
        value(c)?;
        c.w("), ");
        elem(c)?;
        c.w(")");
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
        // json_each's value is JSON; a string compared with it is cast to JSON
        // and fails to parse. Compare the element as text. The column takes
        // a name no CEL name can be, so that a value sought that names a
        // column `key` or `value` reads the outer one (SPEC.md, "Columns of
        // a loop source").
        c.w("EXISTS (SELECT 1 FROM (SELECT value AS \"$value\" FROM json_each(");
        array(c)?;
        c.w(")) WHERE json_extract_string(\"$value\", '$') = ");
        elem(c)?;
        c.w(")");
        Ok(())
    }

    fn write_duration(&self, c: &mut Converter, value: i128, unit: &str) {
        // INTERVAL -1 HOUR is a syntax error: a signed quantity is
        // parenthesized.
        if value < 0 {
            c.w(&format!("INTERVAL ({value}) {unit}"));
        } else {
            c.w(&format!("INTERVAL {value} {unit}"));
        }
    }

    fn write_interval(&self, c: &mut Converter, value: F, unit: &str) -> R {
        c.w("INTERVAL (");
        value(c)?;
        c.w(&format!(") {unit}"));
        Ok(())
    }

    fn write_interval_literal(&self, c: &mut Converter, value: &str, unit: &str) -> R {
        c.w(&format!("INTERVAL {value} {unit}"));
        Ok(())
    }

    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R {
        c.w(&format!("EXTRACT({part} FROM "));
        x(c)?;
        if let Some(tz) = tz {
            c.w(" AT TIME ZONE ");
            tz(c)?;
        }
        c.w(")");
        if part == "MILLISECONDS" {
            // The field includes the seconds (7123 for 15:25:07.123).
            c.w(" % 1000");
        }
        Ok(())
    }

    fn write_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R {
        c.w("CONTAINS(");
        haystack(c)?;
        c.w(", ");
        needle(c)?;
        c.w(")");
        Ok(())
    }

    fn write_split(&self, c: &mut Converter, s: F, delim: F) -> R {
        c.w("STRING_SPLIT(");
        s(c)?;
        c.w(", ");
        delim(c)?;
        c.w(")");
        Ok(())
    }

    fn write_split_with_limit(&self, c: &mut Converter, s: F, delim: F, limit: i64) -> R {
        // STRING_SPLIT has no limit: keep the first limit - 1 pieces and join
        // the rest back with the delimiter.
        c.w("CASE WHEN array_length(");
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!(") > {limit} THEN "));
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!("[1:{}] || [array_to_string(", limit - 1));
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!("[{limit}:], "));
        delim(c)?;
        c.w(")] ELSE ");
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
        c.w("printf(");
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

    fn write_comprehension_source(&self, c: &mut Converter, source: F, iter_var: &str) -> R {
        // FROM UNNEST(arr) AS a binds a to a struct row; the column-alias
        // form binds the value.
        self.write_unnest(c, source)?;
        c.w(&format!(" AS _t({iter_var})"));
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
        // The JSON array cast to VARCHAR[] is its elements as unquoted text;
        // to JSON[], JSON values, for an array of objects.
        let list_type = if elements_as_json {
            "JSON[]"
        } else {
            "VARCHAR[]"
        };
        self.write_comprehension_source(
            c,
            &mut |c: &mut Converter| {
                c.w("CAST(");
                array(c, true)?;
                c.w(&format!(" AS {list_type})"));
                Ok(())
            },
            iter_var,
        )
    }

    fn write_array_subquery_open(&self, c: &mut Converter) {
        c.w("ARRAY(SELECT ");
    }

    fn write_array_subquery_expr_close(&self, _c: &mut Converter) {}

    fn convert_regex(&self, re2: &str) -> Result<(String, bool), Error> {
        util::convert_re2_to_native(re2, util::BraceMode::Literal, false)
    }

    fn write_struct_open(&self, c: &mut Converter) {
        c.w("ROW(");
    }

    fn max_identifier_length(&self) -> usize {
        0
    }

    /// DuckDB: none documented.
    fn max_column_name_length(&self) -> usize {
        0
    }

    fn reserved_words(&self) -> (&'static [&'static str], &'static str) {
        (RESERVED, "DuckDB")
    }

    fn validate_field_name(&self, name: &str) -> R {
        util::validate_sql_field_name(name, RESERVED, "DuckDB", self.max_column_name_length())
    }

    fn supports_native_arrays(&self) -> bool {
        true
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}
