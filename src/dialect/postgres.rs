//! PostgreSQL.

use super::{F, JsonKind, R, Sought, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::path::Step;
use crate::reserved;
use crate::util;

/// PostgreSQL 16 and later.
pub(crate) struct Postgres;

fn quote_key(key: &str) -> String {
    format!("'{}'", key.replace('\'', "''"))
}

/// One step of a JSON path after `->` or `->>`: a quoted key, or a list
/// index as a number (`tree->'rows'->0`), a computed one in parentheses
/// (`tree->'rows'->(K)`).
fn write_arrow_step(c: &mut Converter, step: &Step) -> R {
    match step {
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

/// The key sought after `->`: a literal, a parameter or a column as it is,
/// anything else in parentheses, since `->` binds more tightly than what it
/// holds.
fn write_key_operand(c: &mut Converter, elem: F) -> R {
    let start = c.len();
    elem(c)?;
    let written = c.take_from(start);
    if is_literal_or_placeholder(&written) || is_column_name(&written) {
        c.w(&written);
    } else {
        c.w("(");
        c.w(&written);
        c.w(")");
    }
    Ok(())
}

/// Whether `s` is a column, `name` or `table.name`, each part a plain name
/// that does not begin with a digit.
fn is_column_name(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').count() <= 2
        && s.split('.').all(|part| {
            part.bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

/// Whether `s` is one string literal (`'a''b'`) or a placeholder (`$1`):
/// a number after `->` would index a list.
fn is_literal_or_placeholder(s: &str) -> bool {
    if let Some(digits) = s.strip_prefix('$') {
        return !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    }
    s.len() >= 2
        && s.starts_with('\'')
        && s.ends_with('\'')
        && !s[1..s.len() - 1].replace("''", "").contains('\'')
}

/// The lists a read of `keys` must test to be arrays: each list indexed by
/// the last step, or by a step followed by another index. `jsonb`'s `->`
/// and `->>` with an integer read a scalar as a list of one; a key after
/// the index finds nothing in a scalar (SPEC.md, "JSON key chains", "An
/// index reads only a list").
fn guarded_lists(keys: &[Step]) -> Vec<usize> {
    (0..keys.len())
        .filter(|&i| keys[i].is_index() && keys.get(i + 1).is_none_or(Step::is_index))
        .collect()
}

/// Whether `s` is an integer literal as written: an optional `-`, then digits.
fn is_integer_literal(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

impl Postgres {
    /// A read of `keys` in `base`, as text or as JSON, made only where each
    /// list of [`guarded_lists`] is an array on `jsonb`: `CASE WHEN
    /// jsonb_typeof(doc->'labels') = 'array' THEN doc->'labels'->>0 END`.
    /// `json`'s `->` gives NULL for a scalar, and takes no test. A read
    /// through an index that reads nothing is `NULL`.
    fn write_guarded_read(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        text: bool,
        is_jsonb: bool,
    ) -> R {
        if crate::path::reads_nothing(keys) {
            c.w("NULL");
            return Ok(());
        }
        let lists = if is_jsonb {
            guarded_lists(keys)
        } else {
            Vec::new()
        };
        if lists.is_empty() {
            return self.json_path_steps(c, base, keys, text);
        }
        c.w("CASE WHEN ");
        for (n, &i) in lists.iter().enumerate() {
            if n > 0 {
                c.w(" AND ");
            }
            c.w("jsonb_typeof(");
            if i == 0 {
                base(c)?;
            } else {
                self.json_path_steps(c, &mut *base, &keys[..i], false)?;
            }
            c.w(") = 'array'");
        }
        c.w(" THEN ");
        self.json_path_steps(c, base, keys, text)?;
        c.w(" END");
        Ok(())
    }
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
        field: &Step,
        is_final: bool,
    ) -> R {
        base(c)?;
        c.w(if is_final { "->>" } else { "->" });
        write_arrow_step(c, field)
    }

    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        let is_jsonb = c.root_jsonb;
        self.write_guarded_read(c, base, keys, true, is_jsonb)
    }

    fn write_json_path_as_json(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        let is_jsonb = c.root_jsonb;
        self.write_guarded_read(c, base, keys, false, is_jsonb)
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
        keys: &[Step],
    ) -> R {
        // `->` with an integer reads only an array; jsonb_extract_path would
        // read the index '0' as a key of an object (SPEC.md, "JSON key
        // chains", "A chain after a list index").
        if !is_jsonb || crate::path::has_index(keys) {
            self.json_path_steps(c, base, keys, false)?;
            c.w(" IS NOT NULL");
            return Ok(());
        }
        c.w("jsonb_extract_path(");
        base(c)?;
        for key in keys {
            c.w(", ");
            write_arrow_step(c, key)?;
        }
        c.w(") IS NOT NULL");
        Ok(())
    }

    fn write_json_object_test(
        &self,
        c: &mut Converter,
        base: F,
        parents: &[Step],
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
            self.json_path_steps(c, base, parents, false)?;
        }
        c.w(") = 'object'");
        Ok(())
    }

    fn write_json_null_test(&self, c: &mut Converter, base: F, keys: &[Step], is_jsonb: bool) -> R {
        c.w(if is_jsonb {
            "jsonb_typeof("
        } else {
            "json_typeof("
        });
        self.write_guarded_read(c, base, keys, false, is_jsonb)?;
        c.w(") = 'null'");
        Ok(())
    }

    fn write_json_number_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        is_jsonb: bool,
    ) -> Result<bool, Error> {
        c.w(if is_jsonb {
            "jsonb_typeof("
        } else {
            "json_typeof("
        });
        self.write_guarded_read(c, base, keys, false, is_jsonb)?;
        c.w(") = 'number'");
        Ok(true)
    }

    /// Through a computed index the read is guarded (`CASE WHEN <array>
    /// THEN ... END`), and its number is read from it as JSON: `((J) #>>
    /// '{}')::numeric`.
    fn write_json_index_number(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        if !crate::path::has_computed(keys) {
            return self.write_json_number(c, &mut |c: &mut Converter| {
                self.write_json_path(c, &mut *base, keys)
            });
        }
        let is_jsonb = c.root_jsonb;
        c.w("((");
        self.write_guarded_read(c, base, keys, false, is_jsonb)?;
        c.w(") #>> '{}')::numeric");
        Ok(())
    }

    /// `CAST(i AS INTEGER)`: `->` of `jsonb` takes an int4, and `jsonb ->
    /// bigint` does not exist.
    fn write_int_list_index(&self, c: &mut Converter, index: F, _cast: bool) -> R {
        c.w("CASE WHEN ");
        index(c)?;
        c.w(" BETWEEN 0 AND 2147483647 THEN CAST(");
        index(c)?;
        c.w(" AS INTEGER) END");
        Ok(())
    }

    /// `(r #>> '{}')`: the text of a scalar, NULL for a JSON null.
    fn write_json_element_as_text(&self, c: &mut Converter, iter_var: &str) -> bool {
        c.w(&format!("({iter_var} #>> '{{}}')"));
        true
    }

    fn json_key_membership_is_null_safe(&self) -> bool {
        true
    }

    fn json_type_names(&self) -> Option<(&'static str, &'static str)> {
        Some(("array", "object"))
    }

    fn write_json_type_of(
        &self,
        c: &mut Converter,
        is_jsonb: bool,
        _base: F,
        _keys: &[Step],
        value: F,
    ) -> R {
        c.w(if is_jsonb {
            "jsonb_typeof("
        } else {
            "json_typeof("
        });
        value(c)?;
        c.w(")");
        Ok(())
    }

    /// `X->'q' IS NOT NULL`: the key as a value, a JSON null under it
    /// present.
    fn write_json_key_membership(&self, c: &mut Converter, elem: F, value: F) -> R {
        value(c)?;
        c.w("->");
        write_key_operand(c, elem)?;
        c.w(" IS NOT NULL");
        Ok(())
    }

    /// `X @> jsonb_build_array(v)`, which matches a JSON value of the same
    /// type only, JSON null for a NULL `v`; a `json` value is cast.
    fn write_typed_json_array_membership(
        &self,
        c: &mut Converter,
        sought: Sought,
        is_jsonb: bool,
        elem: F,
        array: F,
    ) -> R {
        if is_jsonb {
            array(c)?;
        } else {
            c.w("(");
            array(c)?;
            c.w(")::jsonb");
        }
        c.w(" @> jsonb_build_array(");
        // jsonb_build_array takes "any": a bound number has no type there,
        // and cannot be prepared without one.
        let start = c.len();
        elem(c)?;
        let written = c.take_from(start);
        let placeholder = written.len() > 1
            && written.starts_with('$')
            && written[1..].bytes().all(|b| b.is_ascii_digit());
        c.w(&written);
        if placeholder && sought == Sought::Number {
            c.w("::numeric");
        }
        c.w(")");
        Ok(())
    }

    fn json_kind_type_test(&self, kind: JsonKind) -> Option<&'static str> {
        Some(match kind {
            JsonKind::Number => " = 'number'",
            JsonKind::String => " = 'string'",
            JsonKind::Bool => " = 'boolean'",
            JsonKind::Array => " = 'array'",
        })
    }

    fn write_json_element_kind_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
        is_jsonb: bool,
        kind: JsonKind,
    ) -> R {
        let name = match kind {
            JsonKind::Number => "number",
            JsonKind::String => "string",
            JsonKind::Bool => "boolean",
            JsonKind::Array => "array",
        };
        let f = if is_jsonb {
            "jsonb_typeof"
        } else {
            "json_typeof"
        };
        c.w(&format!("{f}({iter_var}) = '{name}'"));
        Ok(())
    }

    fn write_json_element_kind_value(
        &self,
        c: &mut Converter,
        iter_var: &str,
        kind: JsonKind,
    ) -> R {
        c.w(&format!("({iter_var} #>> '{{}}')"));
        match kind {
            JsonKind::Number => c.w("::numeric"),
            JsonKind::Bool => c.w("::boolean"),
            JsonKind::String | JsonKind::Array => {}
        }
        Ok(())
    }

    fn write_json_element_null_test(&self, c: &mut Converter, iter_var: &str, is_jsonb: bool) -> R {
        let f = if is_jsonb {
            "jsonb_typeof"
        } else {
            "json_typeof"
        };
        c.w(&format!("{f}({iter_var}) = 'null'"));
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
        // the row: the alias names the column too, always, so that no name
        // of the predicate finds the column or an outer one of the same name
        // (SPEC.md, "Columns of a loop source").
        c.w("(");
        c.w(iter_var);
        c.w(")");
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
