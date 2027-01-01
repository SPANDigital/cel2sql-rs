//! PostgreSQL.

use super::{F, R, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::reserved;
use crate::util;

/// PostgreSQL 16 and later.
pub(crate) struct Postgres;

fn quote_key(key: &str) -> String {
    format!("'{}'", key.replace('\'', "''"))
}

/// One step of a JSON path after `->` or `->>`: a quoted key, or a list
/// index as a number (`tree->'rows'->0`).
fn arrow_step(step: &str) -> String {
    match crate::util::step_index(step) {
        Some(i) => i.to_string(),
        None => quote_key(step),
    }
}

/// Whether `s` is an integer literal as written: an optional `-`, then digits.
fn is_integer_literal(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

impl SqlDialect for Postgres {
    fn empty_list_branch(&self) -> Option<&'static str> {
        Some("'{}'")
    }

    fn duration_total_is_integer(&self) -> bool {
        false
    }

    fn write_json_array_in_concat(
        &self,
        c: &mut Converter,
        array: F,
        is_jsonb: bool,
        number: Option<&str>,
        _column: bool,
    ) -> R {
        // The elements as text, as JSON membership reads them; the
        // concatenation's guard makes a NULL list NULL. A list of numbers
        // is cast to an array of its type.
        let cast = number.map(|t| match t {
            "double" => "DOUBLE PRECISION[]",
            "uint" => "NUMERIC[]",
            _ => "BIGINT[]",
        });
        if cast.is_some() {
            c.w("CAST(");
        }
        c.w("ARRAY(SELECT ");
        self.write_json_array_elements(c, is_jsonb, true, array)?;
        c.w(")");
        if let Some(t) = cast {
            c.w(" AS ");
            c.w(t);
            c.w(")");
        }
        Ok(())
    }

    fn guards_list_concatenation(&self) -> bool {
        true
    }

    fn write_list_of_lists_length(&self, c: &mut Converter, list: F) -> R {
        // CARDINALITY counts every element of a two-dimensional array; the
        // first dimension's ARRAY_LENGTH is NULL for an empty one.
        c.w("COALESCE(ARRAY_LENGTH(");
        list(c)?;
        c.w(", 1), CARDINALITY(");
        list(c)?;
        c.w("))");
        Ok(())
    }

    fn write_nested_list_length(&self, c: &mut Converter, list: F) -> R {
        // CARDINALITY counts every element of every dimension; the first
        // dimension's ARRAY_LENGTH is NULL for an empty array too.
        c.w("CASE WHEN ");
        list(c)?;
        c.w(" IS NULL THEN NULL ELSE COALESCE(ARRAY_LENGTH(");
        list(c)?;
        c.w(", 1), 0) END");
        Ok(())
    }

    fn accessor_is_integer(&self) -> bool {
        // EXTRACT is a numeric (PostgreSQL 14 and later).
        false
    }

    fn display_name(&self) -> &'static str {
        "PostgreSQL"
    }

    fn as_dyn(&self) -> &dyn SqlDialect {
        self
    }

    fn write_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        c.w(&format!("'\\x{}'", util::hex(value)));
    }

    fn write_typed_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        self.write_bytes_literal(c, value);
        c.w("::bytea");
    }

    fn write_param_placeholder(&self, c: &mut Converter, index: usize) {
        c.w(&format!("${index}"));
    }

    fn json_concat_right_operand_needs_parentheses(&self) -> bool {
        true
    }

    fn write_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        case_insensitive: bool,
    ) -> R {
        target(c)?;
        c.w(if case_insensitive { " ~* " } else { " ~ " });
        self.write_string_literal(c, pattern);
        Ok(())
    }

    fn write_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        target(c)?;
        c.w(" ~ ");
        pattern(c)
    }

    fn write_like_escape(&self, c: &mut Converter) {
        c.w(" ESCAPE E'\\\\'");
    }

    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        elem(c)?;
        c.w(" = ANY(");
        array(c)?;
        c.w(")");
        Ok(())
    }

    fn json_uint_type(&self) -> Option<&'static str> {
        Some("NUMERIC")
    }

    fn json_uint_division_operator(&self) -> Result<Option<&'static str>, Error> {
        // DIV of two NUMERICs truncates toward zero.
        Ok(None)
    }

    fn type_name(&self, cel_type: &str) -> String {
        match cel_type {
            "bool" => "BOOLEAN",
            "bytes" => "BYTEA",
            "double" => "DOUBLE PRECISION",
            "int" | "uint" => "BIGINT",
            "string" => "TEXT",
            "timestamp" => "TIMESTAMP WITH TIME ZONE",
            other => return other.to_ascii_uppercase(),
        }
        .to_string()
    }

    fn write_bool_to_int_cast(&self, c: &mut Converter, _cel_type: &str, x: F) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS INTEGER)");
        Ok(())
    }

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R {
        x(c)?;
        c.w("::numeric");
        Ok(())
    }

    fn write_epoch_extract(&self, c: &mut Converter, x: F) -> R {
        c.w("EXTRACT(EPOCH FROM ");
        x(c)?;
        c.w(")::bigint");
        Ok(())
    }

    fn write_timestamp_cast(&self, c: &mut Converter, x: F) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS TIMESTAMP WITH TIME ZONE)");
        Ok(())
    }

    fn write_timestamp_from_unix_seconds(&self, c: &mut Converter, n: F) -> R {
        c.w("to_timestamp(");
        n(c)?;
        c.w(")");
        Ok(())
    }

    fn write_array_literal_open(&self, c: &mut Converter) {
        c.w("ARRAY[");
    }

    fn write_array_literal_close(&self, c: &mut Converter) {
        c.w("]");
    }

    fn write_array_length(&self, c: &mut Converter, dimension: u32, x: F) -> R {
        c.w("COALESCE(ARRAY_LENGTH(");
        x(c)?;
        c.w(&format!(", {dimension}), 0)"));
        Ok(())
    }

    fn json_array_membership_needs_coalesce(&self) -> bool {
        true
    }

    fn write_split_length(&self, c: &mut Converter, split: F) -> R {
        c.w("CARDINALITY(");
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

    fn subscript_needs_parentheses(&self) -> bool {
        true
    }

    fn write_empty_typed_array(&self, c: &mut Converter, type_name: &str) {
        c.w(&format!("ARRAY[]::{type_name}[]"));
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &str,
        is_final: bool,
    ) -> R {
        base(c)?;
        c.w(if is_final { "->>" } else { "->" });
        c.w(&arrow_step(field));
        Ok(())
    }

    fn write_json_root_index(&self, c: &mut Converter, base: F, index: i64) -> R {
        base(c)?;
        c.w(&format!("->>{index}"));
        Ok(())
    }

    fn write_json_path_index(&self, c: &mut Converter, base: F, keys: &[String], index: i64) -> R {
        if keys.is_empty() {
            return self.write_json_root_index(c, base, index);
        }
        // doc->'labels'->>0: (doc->>'labels')[1] is a syntax error.
        self.json_path_steps(c, base, keys, false)?;
        c.w(&format!("->>{index}"));
        Ok(())
    }

    /// `x->'k' IS NOT NULL`, on `jsonb` as on `json`: `x ? 'k'` is true
    /// where `x` is a list holding the string `k`, or that string itself
    /// (SPEC.md, "JSON key chains", "`has()` where CEL fails").
    fn write_json_existence(&self, c: &mut Converter, _is_jsonb: bool, field: &str, base: F) -> R {
        base(c)?;
        c.w("->");
        c.w(&quote_key(field));
        c.w(" IS NOT NULL");
        Ok(())
    }

    fn write_json_path_existence(
        &self,
        c: &mut Converter,
        is_jsonb: bool,
        base: F,
        keys: &[String],
    ) -> R {
        // `->` with an integer reads only an array; jsonb_extract_path would
        // read the index '0' as a key of an object (SPEC.md, "JSON key
        // chains", "A chain after a list index").
        let has_index = keys.iter().any(|k| crate::util::step_index(k).is_some());
        if !is_jsonb || has_index {
            self.write_json_path_as_json(c, base, keys)?;
            c.w(" IS NOT NULL");
            return Ok(());
        }
        c.w("jsonb_extract_path(");
        base(c)?;
        for key in keys {
            c.w(", ");
            c.w(&quote_key(key));
        }
        c.w(") IS NOT NULL");
        Ok(())
    }

    fn write_json_object_test(
        &self,
        c: &mut Converter,
        base: F,
        parents: &[String],
        is_jsonb: bool,
    ) -> R {
        c.w(if is_jsonb {
            "jsonb_typeof("
        } else {
            "json_typeof("
        });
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
        is_jsonb: bool,
    ) -> R {
        c.w(if is_jsonb {
            "jsonb_typeof("
        } else {
            "json_typeof("
        });
        self.write_json_path_as_json(c, base, keys)?;
        c.w(") = 'null'");
        Ok(())
    }

    fn write_json_index_null_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[String],
        index: i64,
        is_jsonb: bool,
    ) -> R {
        c.w(if is_jsonb {
            "jsonb_typeof("
        } else {
            "json_typeof("
        });
        if keys.is_empty() {
            base(c)?;
        } else {
            self.json_path_steps(c, base, keys, false)?;
        }
        c.w(&format!("->{index}) = 'null'"));
        Ok(())
    }

    fn write_json_array_elements(
        &self,
        c: &mut Converter,
        is_jsonb: bool,
        as_text: bool,
        x: F,
    ) -> R {
        c.w(match (is_jsonb, as_text) {
            (true, true) => "jsonb_array_elements_text(",
            (true, false) => "jsonb_array_elements(",
            (false, true) => "json_array_elements_text(",
            (false, false) => "json_array_elements(",
        });
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_array_length(&self, c: &mut Converter, x: F, is_jsonb: bool) -> R {
        c.w(if is_jsonb {
            "jsonb_array_length("
        } else {
            "json_array_length("
        });
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_json_array_membership(
        &self,
        c: &mut Converter,
        json_func: &str,
        elem: F,
        array: F,
    ) -> R {
        elem(c)?;
        c.w(" = ANY(ARRAY(SELECT ");
        c.w(json_func);
        c.w("(");
        array(c)?;
        c.w(")))");
        Ok(())
    }

    fn write_nested_json_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        elem(c)?;
        c.w(" = ANY(ARRAY(SELECT jsonb_array_elements_text(");
        array(c)?;
        c.w(")))");
        Ok(())
    }

    fn write_duration(&self, c: &mut Converter, value: i128, unit: &str) {
        c.w(&format!("INTERVAL '{value} {unit}'"));
    }

    fn write_interval(&self, c: &mut Converter, value: F, unit: &str) -> R {
        // An integer literal, with its sign, goes inside the string; anything
        // else multiplies an interval of one unit (SPEC.md, "Intervals").
        let start = c.len();
        value(c)?;
        let quantity = c.take_from(start);
        if is_integer_literal(&quantity) {
            c.w(&format!("INTERVAL '{quantity} {unit}'"));
        } else {
            c.w(&format!("({quantity}) * INTERVAL '1 {unit}'"));
        }
        Ok(())
    }

    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R {
        let floor = matches!(part, "SECOND" | "MILLISECONDS");
        if floor {
            c.w("FLOOR(");
        }
        c.w("EXTRACT(");
        c.w(part);
        c.w(" FROM ");
        x(c)?;
        if let Some(tz) = tz {
            c.w(" AT TIME ZONE ");
            tz(c)?;
        }
        c.w(")");
        match part {
            "SECOND" => c.w(")"),
            "MILLISECONDS" => c.w(") % 1000"),
            _ => {}
        }
        Ok(())
    }

    fn write_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R {
        c.w("POSITION(");
        needle(c)?;
        c.w(" IN ");
        haystack(c)?;
        c.w(") > 0");
        Ok(())
    }

    fn write_substring_int(&self, c: &mut Converter, x: F, _grouped: bool) -> R {
        // SUBSTRING takes integer, and a CEL int is bigint (SPEC.md,
        // "SUBSTRING arguments").
        c.w("CAST(");
        x(c)?;
        c.w(" AS INTEGER)");
        Ok(())
    }

    fn write_split(&self, c: &mut Converter, s: F, delim: F) -> R {
        c.w("regexp_split_to_array(");
        s(c)?;
        c.w(", '***=' || ");
        delim(c)?;
        c.w(")");
        Ok(())
    }

    fn write_split_with_limit(&self, c: &mut Converter, s: F, delim: F, limit: i64) -> R {
        c.w("CASE WHEN CARDINALITY(");
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!(") > {limit} THEN ("));
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!(")[1:{}] || ARRAY_TO_STRING((", limit - 1));
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(&format!(")[{limit}:], "));
        delim(c)?;
        c.w(") ELSE ");
        self.write_split(c, &mut *s, &mut *delim)?;
        c.w(" END");
        Ok(())
    }

    fn write_join(&self, c: &mut Converter, array: F, delim: F) -> R {
        c.w("ARRAY_TO_STRING(");
        array(c)?;
        c.w(", ");
        delim(c)?;
        c.w(", '')");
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
        is_jsonb: bool,
        elements_as_json: bool,
    ) -> R {
        self.write_json_array_elements(
            c,
            is_jsonb,
            !elements_as_json,
            &mut |c: &mut Converter| array(c, true),
        )?;
        c.w(" AS ");
        c.w(iter_var);
        // The functions name their column `value`, and the alias names only
        // the row: where the variable has the name of a variable of the
        // environment, or of an enclosing iteration variable, the alias
        // names the column too, so that the name finds the element and not
        // the outer column or row (SPEC.md, "JSON lists", "An iteration
        // variable with the name of a variable").
        if c.names_environment_variable(iter_var) || c.shadows_iteration_variable(iter_var) {
            c.w("(");
            c.w(iter_var);
            c.w(")");
        }
        Ok(())
    }

    fn write_array_subquery_open(&self, c: &mut Converter) {
        c.w("ARRAY(SELECT ");
    }

    fn write_array_subquery_expr_close(&self, _c: &mut Converter) {}

    fn convert_regex(&self, re2: &str) -> Result<(String, bool), Error> {
        util::convert_re2_to_posix(re2)
    }

    fn write_struct_open(&self, c: &mut Converter) {
        c.w("ROW(");
    }

    fn max_identifier_length(&self) -> usize {
        util::MAX_POSTGRESQL_IDENTIFIER_LENGTH
    }

    /// PostgreSQL: 63 bytes (NAMEDATALEN - 1).
    fn max_column_name_length(&self) -> usize {
        util::MAX_POSTGRESQL_IDENTIFIER_LENGTH
    }

    fn reserved_words(&self) -> (&'static [&'static str], &'static str) {
        (reserved::POSTGRESQL, "SQL")
    }

    fn supports_native_arrays(&self) -> bool {
        true
    }

    fn supports_jsonb(&self) -> bool {
        true
    }
}
