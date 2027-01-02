//! The SQL dialects.
//!
//! Everything that differs between SQL engines is a method of [`SqlDialect`].
//! The converter decides what an expression means; the dialect decides how it
//! is spelled. A method that writes a compound form takes its sub-expressions
//! as callbacks ([`F`]), each of which writes one sub-expression through the
//! converter; a callback may be called more than once, and each call binds its
//! parameters again.
//!
//! The default methods are the most common SQL. They mirror the hooks of the
//! other cel2sql libraries (Python's `dialect/_base.py`), so that each dialect
//! overrides only where it differs.

pub(crate) mod bigquery;
pub(crate) mod duckdb;
pub(crate) mod mysql;
pub(crate) mod opensearch;
pub(crate) mod postgres;
pub(crate) mod spark;
pub(crate) mod sqlite;

use crate::converter::Converter;
use crate::error::Error;
use crate::path::Step;
use crate::util;

pub(crate) type R = Result<(), Error>;

/// What a membership in a JSON value seeks (SPEC.md, "JSON lists", "A value
/// sought that is not a string literal").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sought {
    /// A string literal or parameter, or a JSON value, compared with the
    /// text of each element.
    Text,
    /// A column, whose NULL is CEL's `null`.
    Column,
    /// A number literal.
    Number,
    /// A column declared with a number type, whose NULL is CEL's `null`:
    /// compared with JSON numbers and nulls only, and in no object's keys.
    NumberColumn,
    /// An expression that may fail, NULL where it does.
    MayFail,
}

/// The JSON type a loop element is compared as (SPEC.md, "JSON key chains",
/// "Loop elements compared with a value").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JsonKind {
    Number,
    String,
    Bool,
    Array,
}
/// A callback that writes one sub-expression.
pub(crate) type F<'f> = &'f mut dyn FnMut(&mut Converter) -> R;

/// What a value of the `sql-datetime` environment (or a timestamp) is, for
/// arithmetic with an interval or a duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DateKind {
    Date,
    DateTime,
    Time,
    Timestamp,
}

fn unsupported(what: &str, dialect: &dyn SqlDialect) -> Error {
    Error::UnsupportedDialectFeature(format!(
        "{what} is not supported by {}",
        dialect.display_name()
    ))
}

/// The digits after the `.` of the seconds of a timestamp literal, empty for
/// a whole second.
pub(crate) fn timestamp_literal_fraction(text: &str) -> &str {
    let rest = text.split_once('.').map_or("", |(_, rest)| rest);
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len());
    &rest[..end]
}

/// Whether a timestamp literal has a fraction of a second that is not all
/// zeros (SPEC.md "Timestamp literals": trailing zeros do not count).
pub(crate) fn timestamp_literal_has_fraction(text: &str) -> bool {
    timestamp_literal_fraction(text).bytes().any(|b| b != b'0')
}

pub(crate) trait SqlDialect: Sync {
    /// The dialect's name, for messages.
    fn display_name(&self) -> &'static str;

    // --- Literals ---

    /// A string literal. Every inlined string goes through this method.
    /// Default: single quotes, a `'` doubled; correct only where a backslash
    /// is an ordinary character in a string literal.
    fn write_string_literal(&self, c: &mut Converter, value: &str) {
        c.w("'");
        c.w(&value.replace('\'', "''"));
        c.w("'");
    }

    /// Fails where an inline binary literal cannot be written.
    fn check_bytes_literal(&self) -> R {
        Ok(())
    }

    /// A binary literal, typed by its context (the other operand of a
    /// comparison).
    fn write_bytes_literal(&self, c: &mut Converter, value: &[u8]);

    /// A binary literal that is binary without context. Default: as
    /// [`SqlDialect::write_bytes_literal`].
    fn write_typed_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        self.write_bytes_literal(c, value);
    }

    /// The placeholder of parameter `index` (from 1).
    fn write_param_placeholder(&self, c: &mut Converter, index: usize);

    // --- Operators ---

    fn write_string_concat(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" || ");
        rhs(c)
    }

    fn write_list_concat(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" || ");
        rhs(c)
    }

    /// `map()` or `filter()` (`list`) as an operand of a list concatenation:
    /// where the result of an empty one is NULL (MySQL's JSON_ARRAYAGG), an
    /// empty list instead, so that the concatenation is not NULL.
    fn write_comprehension_list_in_concat(&self, _c: &mut Converter, list: F) -> R {
        list(_c)
    }

    /// Whether [`SqlDialect::write_comprehension_list_in_concat`] changes
    /// anything, and so a list that may be NULL needs its own guard.
    fn empty_comprehension_list_is_null(&self) -> bool {
        false
    }

    /// Whether a concatenation of lists is guarded by the NULL tests of its
    /// operands, `CASE WHEN T(a) AND T(b) THEN a || b END` (PostgreSQL,
    /// whose `||` takes a NULL array as an empty one; SPEC.md, "NULL lists in
    /// a concatenation").
    fn guards_list_concatenation(&self) -> bool {
        false
    }

    /// Whether a `map()` or `filter()` operand of a concatenation, or such a
    /// branch of a conditional operand, is guarded in place by the NULL test
    /// of the list it reads (MySQL, DuckDB).
    fn guards_built_list_concat_operand(&self) -> bool {
        false
    }

    /// A list held in JSON as an operand of a concatenation, written as the
    /// dialect's native list of its elements as text (PostgreSQL has no
    /// `jsonb || text[]`), or with `number` (`int`, `uint`, `double`), the
    /// declared element type, as a native list of that type (SPEC.md, "JSON
    /// lists", "JSON lists of numbers"). `column`: the list is a repeated
    /// JSON column, not a path into a JSON value. Refused by default.
    fn write_json_array_in_concat(
        &self,
        _c: &mut Converter,
        _array: F,
        _is_jsonb: bool,
        _number: Option<&str>,
        _column: bool,
    ) -> R {
        Err(unsupported(
            "a concatenation with a list held in JSON",
            self.as_dyn(),
        ))
    }

    /// Whether membership in a JSON list of numbers reads it as a native
    /// array of its type; false where lists are JSON (MySQL) or the JSON
    /// functions give numbers (SQLite's `json_each`), and on OpenSearch.
    fn has_typed_json_arrays(&self) -> bool {
        true
    }

    /// A JSON list of numbers as a native list of `number`, for membership:
    /// [`SqlDialect::write_json_array_in_concat`] by default.
    fn write_typed_json_array(
        &self,
        c: &mut Converter,
        array: F,
        is_jsonb: bool,
        number: &str,
    ) -> R {
        self.write_json_array_in_concat(c, array, is_jsonb, Some(number), false)
    }

    /// Whether [`SqlDialect::write_json_array_in_concat`] makes a native
    /// list of the elements as text (false for MySQL, whose lists are JSON).
    fn json_array_in_concat_is_native(&self) -> bool {
        true
    }

    /// Whether the operands of [`SqlDialect::write_list_concat`] are function
    /// arguments, which take no parentheses (MySQL's `JSON_MERGE_PRESERVE`).
    fn list_concat_operands_are_arguments(&self) -> bool {
        false
    }

    /// Whether a list may hold lists (false for BigQuery, which has no
    /// array of arrays).
    fn supports_lists_of_lists(&self) -> bool {
        true
    }

    /// `size()` of a list column whose elements are lists: the number of
    /// inner lists, NULL for a NULL list (SPEC.md, "Lists of lists").
    fn write_list_of_lists_length(&self, c: &mut Converter, list: F) -> R {
        self.write_list_column_length(c, list)
    }

    /// `size()` of a concatenation `list` that may hold lists: the length of
    /// its first dimension, NULL where it is NULL. The default is
    /// [`SqlDialect::write_list_column_length`].
    fn write_nested_list_length(&self, c: &mut Converter, list: F) -> R {
        self.write_list_column_length(c, list)
    }

    /// Whether a JSON access on the right of `||` is parenthesized
    /// (PostgreSQL reads `'x' || j->>'k'` as `('x' || j)->>'k'`).
    fn json_concat_right_operand_needs_parentheses(&self) -> bool {
        false
    }

    /// The parts of a `LIKE` pattern built from an expression, joined.
    fn write_like_pattern_concat(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" || ");
        rhs(c)
    }

    /// `target` matches the literal `pattern`, already converted by
    /// [`SqlDialect::convert_regex`].
    fn write_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        case_insensitive: bool,
    ) -> R;

    /// `target` matches a pattern that is not a literal, passed to the engine
    /// unchanged.
    fn write_regex_match_expr(&self, _c: &mut Converter, _target: F, _pattern: F) -> R {
        Err(unsupported(
            "matches() with a non-literal pattern",
            self.as_dyn(),
        ))
    }

    /// A boolean column used as a predicate. Default: the column.
    fn write_boolean_field_predicate(&self, c: &mut Converter, field: F) -> R {
        field(c)
    }

    /// `x == true/false`, or `!=` with `is_not`: `x IS [NOT] TRUE`.
    fn write_bool_comparison(&self, c: &mut Converter, x: F, value: bool, is_not: bool) -> R {
        x(c)?;
        c.w(if is_not { " IS NOT " } else { " IS " });
        c.w(if value { "TRUE" } else { "FALSE" });
        Ok(())
    }

    /// An integer literal branch of a conditional whose other branch is not
    /// one. Default: the literal.
    fn write_conditional_int_literal(&self, c: &mut Converter, literal: F) -> R {
        literal(c)
    }

    /// A condition that is not a column compared with `true`/`false`, which
    /// must be NULL where the condition is: `(x) = TRUE`, `(x) != FALSE`.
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
        c.w(if value { "TRUE" } else { "FALSE" });
        Ok(())
    }

    /// `x != v` for a column `x` whose NULL is CEL's null.
    fn write_null_safe_ne(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" IS DISTINCT FROM ");
        rhs(c)
    }

    /// `x == v` below the top of the condition, for a column `x`.
    fn write_null_safe_eq(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" IS NOT DISTINCT FROM ");
        rhs(c)
    }

    /// Whether [`SqlDialect::write_null_safe_eq`] is used only in the
    /// condition of a conditional.
    fn null_safe_eq_in_case_condition_only(&self) -> bool {
        false
    }

    /// Whether membership of a NULL column in a literal list is false already.
    fn literal_list_membership_is_null_safe(&self) -> bool {
        false
    }

    /// A constant condition. Default: `TRUE`/`FALSE`.
    fn write_constant_condition(&self, c: &mut Converter, value: bool) {
        c.w(if value { "TRUE" } else { "FALSE" });
    }

    fn write_negated_regex_match(
        &self,
        c: &mut Converter,
        target: F,
        pattern: &str,
        case_insensitive: bool,
    ) -> R {
        c.w("NOT ");
        self.write_regex_match(c, target, pattern, case_insensitive)
    }

    fn write_negated_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        c.w("NOT ");
        self.write_regex_match_expr(c, target, pattern)
    }

    /// Whether `!` is written by pushing the negation down to the leaves of
    /// its operand (OpenSearch) rather than as `NOT`.
    fn pushes_negation_down(&self) -> bool {
        false
    }

    /// The `ESCAPE` clause of a `LIKE`.
    fn write_like_escape(&self, c: &mut Converter);

    /// `elem` is in the list `array`.
    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R;

    /// A JSON value is in a list not held in JSON; NULL where the value is.
    fn write_json_value_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        self.write_array_membership(c, elem, array)
    }

    /// A JSON value is in a list held in JSON. `json_func` is `None` for a
    /// list in a JSON variable.
    fn write_json_value_in_json_array(
        &self,
        c: &mut Converter,
        json_func: Option<&str>,
        elem: F,
        array: F,
    ) -> R {
        match json_func {
            None => self.write_nested_json_array_membership(c, elem, array),
            Some(func) => self.write_json_array_membership(c, func, elem, array),
        }
    }

    // --- Casts ---

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R;

    /// A JSON value whose CEL type is a number, extracted as text, made a
    /// number: the access in parentheses, then
    /// [`SqlDialect::write_cast_to_numeric`].
    fn write_json_number(&self, c: &mut Converter, access: F) -> R {
        self.write_cast_to_numeric(c, &mut |c: &mut Converter| {
            c.w("(");
            access(c)?;
            c.w(")");
            Ok(())
        })
    }

    /// A JSON value whose CEL type is `int` or `uint` (`cel_type`), extracted
    /// as text, as an operand of integer `/` or `%` or in the argument of
    /// `timestamp()`: cast to the dialect's type of `cel_type`,
    /// `CAST(x->>'k' AS BIGINT)` (SPEC.md, "JSON numbers"); a uint to the
    /// unsigned type where there is one (MySQL's SIGNED overflows above
    /// 2^63 - 1).
    fn write_json_int(&self, c: &mut Converter, cel_type: &str, access: F) -> R {
        c.w("CAST(");
        access(c)?;
        c.w(" AS ");
        let t = self.type_name(cel_type);
        c.w(&t);
        c.w(")");
        Ok(())
    }

    /// The exact SQL type a JSON value of CEL type `uint` is cast to
    /// wherever it is used (SPEC.md, "JSON uints"), or `None` where a JSON
    /// uint is refused (SQLite's json_extract gives a REAL above 2^63 - 1).
    fn json_uint_type(&self) -> Option<&'static str> {
        None
    }

    /// The infix operator of `/` with a JSON uint operand, `None` for
    /// `DIV(a, b)`; an error where the division would not be exact.
    fn json_uint_division_operator(&self) -> Result<Option<&'static str>, Error> {
        Ok(self.int_division_operator())
    }

    /// A uint literal, as its digits.
    fn write_uint_literal(&self, c: &mut Converter, value: u64) {
        c.w(&value.to_string());
    }

    /// Whether [`SqlDialect::write_json_int`] is one term, which takes no
    /// parentheses of its own as an operand of `/` or `%`.
    fn json_int_is_one_term(&self) -> bool {
        true
    }

    /// Whether a timestamp accessor's SQL is an integer. False for
    /// PostgreSQL, whose EXTRACT is a numeric: as an operand of integer `/`
    /// it is cast, or `EXTRACT(YEAR FROM x) / 100` would not truncate.
    fn accessor_is_integer(&self) -> bool {
        true
    }

    /// The infix operator of CEL's `/` between ints, which truncates toward
    /// zero, or `None` for the function `DIV(a, b)` (SPEC.md, "Integer
    /// division"). It binds as `*` does.
    fn int_division_operator(&self) -> Option<&'static str> {
        Some("/")
    }

    /// The infix operator of CEL's `%`, with the sign of the dividend, or
    /// `None` for `MOD(a, b)`.
    fn modulo_operator(&self) -> Option<&'static str> {
        None
    }

    /// The SQL type of a CEL type name, for `CAST`.
    fn type_name(&self, cel_type: &str) -> String {
        cel_type.to_ascii_uppercase()
    }

    /// `int(x)`/`uint(x)` of a boolean `x`.
    fn write_bool_to_int_cast(&self, c: &mut Converter, cel_type: &str, x: F) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS ");
        let t = self.type_name(cel_type);
        c.w(&t);
        c.w(")");
        Ok(())
    }

    /// `string(x)` of a boolean `x`; `negated` writes `NOT x`; `nullable` is
    /// false for a literal.
    fn write_bool_to_string_cast(
        &self,
        c: &mut Converter,
        x: F,
        _negated: F,
        _nullable: bool,
    ) -> R {
        c.w("CAST(");
        x(c)?;
        c.w(" AS ");
        let t = self.type_name("string");
        c.w(&t);
        c.w(")");
        Ok(())
    }

    /// The length of a string in characters.
    fn write_string_length(&self, c: &mut Converter, x: F) -> R {
        c.w("LENGTH(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    /// The length of a bytes value in bytes.
    fn write_bytes_length(&self, c: &mut Converter, x: F) -> R {
        c.w("LENGTH(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_epoch_extract(&self, c: &mut Converter, x: F) -> R;

    fn write_timestamp_cast(&self, c: &mut Converter, x: F) -> R;

    /// `timestamp(n)` of an int: the instant `n` seconds after the Unix
    /// epoch (SPEC.md, "Timestamps from numbers"). The default is
    /// [`SqlDialect::write_timestamp_cast`], which reads seconds only on
    /// Spark; every other dialect overrides it.
    fn write_timestamp_from_unix_seconds(&self, c: &mut Converter, n: F) -> R {
        self.write_timestamp_cast(c, n)
    }

    /// `timestamp(text)` of a string literal, written by `x`.
    fn write_timestamp_literal_cast(&self, c: &mut Converter, x: F, _text: &str) -> R {
        self.write_timestamp_cast(c, x)
    }

    /// Whether a comparison of two timestamps compares a value of each side
    /// written by [`SqlDialect::write_timestamp_comparison_operand`] rather
    /// than the timestamps themselves. True for SQLite, which holds a
    /// timestamp as text (SPEC.md, "Timestamp comparisons on SQLite").
    fn compares_timestamps_by_julian_day(&self) -> bool {
        false
    }

    /// One side of a comparison of two timestamps where
    /// [`SqlDialect::compares_timestamps_by_julian_day`]: the timestamp
    /// `value` writes, with each duration of `shifts` added (`"+"`) or
    /// subtracted (`"-"`) in order. For `timestamp(x)`, `value` writes `x`,
    /// not the cast. `literal` is the text of a timestamp literal, whose
    /// string `value` then writes, and `None` for any other timestamp.
    /// `unix_seconds` is true when `value` writes an int, the argument of
    /// `timestamp(n)`: seconds after the Unix epoch.
    fn write_timestamp_comparison_operand(
        &self,
        _c: &mut Converter,
        _value: F,
        _shifts: &mut [(&str, F)],
        _literal: Option<&str>,
        _unix_seconds: bool,
    ) -> R {
        Err(Error::UnsupportedDialectFeature(format!(
            "{} does not compare timestamps by another value",
            self.display_name()
        )))
    }

    // --- Arrays ---

    fn write_array_literal_open(&self, c: &mut Converter);

    fn write_array_literal_close(&self, c: &mut Converter);

    fn write_array_length(&self, c: &mut Converter, dimension: u32, x: F) -> R;

    /// The length of the array a `split()` gives, NULL for a NULL string.
    fn write_split_length(&self, c: &mut Converter, split: F) -> R {
        self.write_array_length(c, 1, split)
    }

    fn write_list_index(&self, c: &mut Converter, array: F, index: F) -> R;

    fn write_list_index_const(&self, c: &mut Converter, array: F, index: i64) -> R;

    /// Whether the dialect has a list index (OpenSearch has none).
    fn supports_list_index(&self) -> bool {
        true
    }

    /// [`SqlDialect::write_list_index_const`] of a list of strings, the
    /// element read as text; `column` where the list is a list column.
    fn write_string_list_index_const(
        &self,
        c: &mut Converter,
        array: F,
        index: i64,
        _column: bool,
    ) -> R {
        self.write_list_index_const(c, array, index)
    }

    /// [`SqlDialect::write_list_index`] of a list of strings, the element
    /// read as text.
    fn write_string_list_index(&self, c: &mut Converter, array: F, index: F) -> R {
        self.write_list_index(c, array, index)
    }

    /// An empty list literal that is a branch of a conditional, where it is
    /// written untyped (PostgreSQL's `'{}'`, since `ARRAY[]` has no type);
    /// `None` to write it as any list literal.
    fn empty_list_branch(&self) -> Option<&'static str> {
        None
    }

    /// Whether a subscripted list that is not a column is parenthesized.
    fn subscript_needs_parentheses(&self) -> bool {
        false
    }

    fn write_empty_typed_array(&self, c: &mut Converter, type_name: &str);

    // --- JSON ---

    /// One step into a JSON value: as text where `is_final`, else as JSON.
    fn write_json_field_access(&self, c: &mut Converter, base: F, step: &Step, is_final: bool)
    -> R;

    /// `keys` (at least one) in turn inside `base`; the last as text.
    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        self.json_path_steps(c, base, keys, true)
    }

    /// `keys` (at least one) in turn inside `base`; the last kept as JSON.
    fn write_json_path_as_json(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        self.json_path_steps(c, base, keys, false)
    }

    /// One [`SqlDialect::write_json_field_access`] per key.
    fn json_path_steps(&self, c: &mut Converter, base: F, keys: &[Step], text: bool) -> R {
        let (last, init) = keys.split_last().expect("at least one key");
        if init.is_empty() {
            return self.write_json_field_access(c, base, last, text);
        }
        self.write_json_field_access(
            c,
            &mut |c: &mut Converter| self.json_path_steps(c, &mut *base, init, false),
            last,
            text,
        )
    }

    /// Whether a one-step JSON access is parenthesized as an operand (DuckDB).
    fn json_comparison_operand_needs_parentheses(&self) -> bool {
        false
    }

    /// `has()` of one key of the JSON value `base`.
    fn write_json_existence(&self, c: &mut Converter, is_jsonb: bool, field: &str, base: F) -> R;

    /// `has()` of a path of two or more keys.
    fn write_json_path_existence(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[Step],
    ) -> R {
        self.write_json_path(c, base, keys)?;
        c.w(" IS NOT NULL");
        Ok(())
    }

    /// Whether `has()` of a JSON key away from the top is guarded by a test
    /// that its parent is an object (SPEC.md, "JSON key chains", "`has()`
    /// where CEL fails"). Spark's form is NULL there already.
    fn json_has_needs_object_guard(&self) -> bool {
        true
    }

    /// Whether `has(x[i].f)`, a key read directly off an element of a list
    /// held in JSON, has an exact form. Spark's reads the element as text,
    /// and a string holding an object (`"{\"b\":null}"`) would list its
    /// keys (SPEC.md, "has() on BigQuery and Spark").
    fn json_has_off_list_element(&self) -> bool {
        true
    }

    /// Whether `has()` of a key of the element of a comprehension over a
    /// JSON list has an exact form. Spark reads the elements through
    /// `from_json(..., 'ARRAY<STRING>')`, which gives a string holding JSON
    /// text as it gives an object (SPEC.md, "has() on BigQuery and Spark").
    fn json_has_on_loop_element(&self) -> bool {
        true
    }

    /// Writes the test that the element of the comprehension over a JSON
    /// list bound to `iter_var` is an object, and returns true; false, with
    /// nothing written, where the dialect keeps a string element a JSON
    /// string, under which no key is found (SPEC.md, "JSON key chains",
    /// "has() on a loop element").
    fn write_json_element_object_test(
        &self,
        _c: &mut Converter,
        _iter_var: &str,
    ) -> Result<bool, Error> {
        Ok(false)
    }

    /// True where the value at `parents` in `base` (`base` itself where
    /// there are none) is a JSON object; NULL or false where it is missing,
    /// NULL or of another type. Read as the JSON null test reads a value.
    fn write_json_object_test(
        &self,
        _c: &mut Converter,
        _base: F,
        _parents: &[Step],
        _is_jsonb: bool,
    ) -> R {
        Err(unsupported("has() of a JSON key", self.as_dyn()))
    }

    /// `has()` of the JSON path `keys` (one or more) in `base` away from the
    /// top: `CASE WHEN <parent is an object> THEN <form> END`.
    fn write_json_has_guard(&self, c: &mut Converter, is_jsonb: bool, base: F, keys: &[Step]) -> R {
        c.w("CASE WHEN ");
        self.write_json_object_test(c, &mut *base, &keys[..keys.len() - 1], is_jsonb)?;
        c.w(" THEN ");
        match keys {
            [Step::Key(key)] => self.write_json_existence(c, is_jsonb, key, base)?,
            _ => self.write_json_path_existence(c, is_jsonb, base, keys)?,
        }
        c.w(" END");
        Ok(())
    }

    /// True where the value at `keys` in `base` is JSON null, NULL where the
    /// key is missing.
    fn write_json_null_test(
        &self,
        _c: &mut Converter,
        _base: F,
        _keys: &[Step],
        _is_jsonb: bool,
    ) -> R {
        Err(unsupported(
            "comparing a JSON value that may be null",
            self.as_dyn(),
        ))
    }

    // --- Computed list indexes (SPEC.md, "Computed list indexes", "An
    // index into a JSON list") ---

    /// The int `K` of a list index read from the JSON value at `keys` in
    /// `base`: `CASE WHEN <JSON number> THEN CASE WHEN v BETWEEN 0 AND
    /// 2147483647 AND v = FLOOR(v) THEN CAST(v AS <int>) END END`, NULL for
    /// anything CEL fails on.
    fn write_json_list_index_value(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        is_jsonb: bool,
    ) -> R {
        let start = c.len();
        c.w("CASE WHEN ");
        let tested = self.write_json_number_test(c, &mut *base, keys, is_jsonb)?;
        if tested {
            c.w(" THEN ");
        } else {
            c.take_from(start);
        }
        let mut v = |c: &mut Converter| self.write_json_index_number(c, &mut *base, keys);
        c.w("CASE WHEN ");
        v(c)?;
        c.w(" BETWEEN 0 AND 2147483647 AND ");
        v(c)?;
        c.w(" = FLOOR(");
        v(c)?;
        c.w(") THEN CAST(");
        v(c)?;
        c.w(&format!(" AS {}) END", self.list_index_int_type()));
        if tested {
            c.w(" END");
        }
        Ok(())
    }

    /// True where the JSON value at `keys` in `base` is a number; returns
    /// false, with nothing written, where the dialect needs no test (its
    /// number is NULL for anything else).
    fn write_json_number_test(
        &self,
        _c: &mut Converter,
        _base: F,
        _keys: &[Step],
        _is_jsonb: bool,
    ) -> Result<bool, Error> {
        Err(unsupported("a list index read from JSON", self.as_dyn()))
    }

    /// The JSON number at `keys` in `base`, the `v` of
    /// [`SqlDialect::write_json_list_index_value`].
    fn write_json_index_number(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        self.write_json_number(c, &mut |c: &mut Converter| {
            self.write_json_path(c, &mut *base, keys)
        })
    }

    /// The int `K` of a double list index `v`: `CASE WHEN v BETWEEN 0 AND
    /// 2147483647 AND v = FLOOR(v) THEN CAST(v AS <int>) END`.
    fn write_double_list_index(&self, c: &mut Converter, v: F) -> R {
        c.w("CASE WHEN ");
        v(c)?;
        c.w(" BETWEEN 0 AND 2147483647 AND ");
        v(c)?;
        c.w(" = FLOOR(");
        v(c)?;
        c.w(") THEN CAST(");
        v(c)?;
        c.w(&format!(" AS {}) END", self.list_index_int_type()));
        Ok(())
    }

    /// The integer type a list index read from JSON is cast to.
    fn list_index_int_type(&self) -> &'static str {
        "INTEGER"
    }

    /// The int `K` of a list index whose CEL type is int: `CASE WHEN i
    /// BETWEEN 0 AND 2147483647 THEN i END`; with `cast`, an int computed
    /// from a JSON number, `CAST(i AS <int>)` in the `THEN`.
    fn write_int_list_index(&self, c: &mut Converter, index: F, cast: bool) -> R {
        c.w("CASE WHEN ");
        index(c)?;
        c.w(" BETWEEN 0 AND 2147483647 THEN ");
        if cast {
            c.w("CAST(");
            index(c)?;
            c.w(&format!(" AS {})", self.list_index_int_type()));
        } else {
            index(c)?;
        }
        c.w(" END");
        Ok(())
    }

    /// Whether `TRUE IN (...)`/`FALSE NOT IN (...)` need `(...) = TRUE` (MySQL).
    fn any_of_subquery_needs_truth_test(&self) -> bool {
        false
    }

    /// Whether guarded membership in a JSON list is wrapped in `COALESCE(..., FALSE)`.
    fn json_array_membership_needs_coalesce(&self) -> bool {
        false
    }

    /// Whether a native list column can be NULL.
    fn list_columns_can_be_null(&self) -> bool {
        true
    }

    /// Whether membership in a native list column below the top is guarded.
    fn list_column_membership_needs_guard(&self) -> bool {
        false
    }

    /// Whether membership in a conditional of lists is supported. OpenSearch
    /// runs a `CASE` as a script, which reads only the first value of a
    /// list field (SPEC.md, "Limits").
    fn supports_membership_in_conditional(&self) -> bool {
        true
    }

    /// Whether membership in a concatenation below the top is guarded by
    /// the concatenation's NULL test: its form is false for a NULL list
    /// (DuckDB's `= ANY`, BigQuery's `IN UNNEST`).
    fn concat_membership_needs_guard(&self) -> bool {
        false
    }

    /// `size()` of a native list column, NULL for a NULL list.
    fn write_list_column_length(&self, c: &mut Converter, list: F) -> R {
        self.write_split_length(c, list)
    }

    /// Whether membership in a JSON list is NULL for a NULL list or value.
    fn json_array_membership_is_null_safe(&self) -> bool {
        false
    }

    /// Whether membership in a repeated JSON column is NULL for a NULL
    /// list (MySQL's JSON_OVERLAPS, Spark's array_contains), so that it
    /// takes no guard below the top.
    fn json_column_membership_is_null_safe(&self) -> bool {
        false
    }

    fn write_json_array_elements(
        &self,
        c: &mut Converter,
        is_jsonb: bool,
        as_text: bool,
        x: F,
    ) -> R;

    fn write_json_array_length(&self, c: &mut Converter, x: F, is_jsonb: bool) -> R;

    fn write_json_array_membership(
        &self,
        c: &mut Converter,
        json_func: &str,
        elem: F,
        array: F,
    ) -> R;

    fn write_nested_json_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R;

    // --- Membership in a `dyn` value (SPEC.md, "JSON lists", "Membership
    // in a `dyn` value") ---

    /// `elem in X` for a JSON value `X` whose type is whichever it is when
    /// the expression runs: a `CASE` on its JSON type, `list` (the
    /// membership in a JSON list, COALESCEd already where it must be) for
    /// an array, the test of the keys for an object, and NULL for anything
    /// else, where CEL fails. With `object_only`, a `map` value held in
    /// JSON: the object branch alone. `value` writes `X` as JSON, the value
    /// at `keys` in `base`. `element` names the iteration variable where `X`
    /// is the element of a comprehension over a JSON list itself. `sought`
    /// says what `elem` is: a number is in no object, a column's NULL is in
    /// no object below the top, and a value that may fail is NULL where it
    /// does (SPEC.md, "JSON lists", "A value sought that is not a string
    /// literal").
    #[allow(clippy::too_many_arguments)]
    fn write_dyn_membership(
        &self,
        c: &mut Converter,
        element: Option<&str>,
        sought: Sought,
        object_only: bool,
        top: bool,
        is_jsonb: bool,
        elem: F,
        base: F,
        keys: &[Step],
        value: F,
        list: F,
    ) -> R {
        let Some((array, object)) = self.json_type_names() else {
            return Err(unsupported("membership in a JSON value", self.as_dyn()));
        };
        let mut type_of = |c: &mut Converter| -> R {
            if let Some(var) = element {
                if self.write_json_element_type(c, var)? {
                    return Ok(());
                }
            }
            self.write_json_type_of(c, is_jsonb, &mut *base, keys, &mut *value)
        };
        if object_only {
            c.w("CASE WHEN ");
            type_of(c)?;
            c.w(&format!(" = '{object}'"));
            // A value sought that may fail is NULL where it does, where the
            // test of the keys is FALSE for a NULL one.
            let guarded =
                sought == Sought::MayFail && !top && self.json_key_membership_is_null_safe();
            if guarded {
                c.w(" AND ");
                elem(c)?;
                c.w(" IS NOT NULL");
            }
            c.w(" THEN ");
            self.write_dyn_key_branch(c, sought, top || guarded, elem, value)?;
            c.w(" END");
            return Ok(());
        }
        c.w("CASE ");
        type_of(c)?;
        c.w(&format!(" WHEN '{array}' THEN "));
        list(c)?;
        c.w(&format!(" WHEN '{object}' THEN "));
        self.write_dyn_key_branch(c, sought, top, elem, value)?;
        c.w(" END");
        Ok(())
    }

    /// The object branch of [`SqlDialect::write_dyn_membership`]: `FALSE`
    /// for a number; for a column below the top `CASE WHEN c IS NULL THEN
    /// FALSE ELSE <keys> END` where the test of the keys is NULL for a NULL
    /// key; for a value that may fail below the top, NULL where it is, on
    /// the dialects whose test is FALSE for a NULL key; else the test of the
    /// keys.
    fn write_dyn_key_branch(
        &self,
        c: &mut Converter,
        sought: Sought,
        top: bool,
        elem: F,
        value: F,
    ) -> R {
        match sought {
            Sought::Number | Sought::NumberColumn => {
                c.w("FALSE");
                Ok(())
            }
            Sought::Column if !top && self.key_membership_is_null_for_null_key() => {
                c.w("CASE WHEN ");
                elem(c)?;
                c.w(" IS NULL THEN FALSE ELSE ");
                self.write_json_key_membership(c, elem, value)?;
                c.w(" END");
                Ok(())
            }
            Sought::MayFail if !top && self.json_key_membership_is_null_safe() => {
                c.w("CASE WHEN ");
                elem(c)?;
                c.w(" IS NOT NULL THEN ");
                self.write_json_key_membership(c, elem, value)?;
                c.w(" END");
                Ok(())
            }
            _ => self.write_json_key_membership(c, elem, value),
        }
    }

    /// Whether the test of the keys of an object is NULL, not FALSE, for a
    /// NULL key, as CEL's `null in {...}` is false: PostgreSQL's
    /// `X->NULL`, MySQL's `NULL MEMBER OF`, DuckDB's `list_contains` and
    /// BigQuery's `X[NULL]` are NULL; SQLite's `EXISTS` is FALSE already.
    fn key_membership_is_null_for_null_key(&self) -> bool {
        true
    }

    /// The list branch of membership in a `dyn` value for a column or a
    /// number sought, which compares JSON values of the same type only:
    /// `X @> jsonb_build_array(v)` on PostgreSQL (SPEC.md, "JSON lists", "A
    /// value sought that is not a string literal"). `array` writes `X` as
    /// JSON.
    fn write_typed_json_array_membership(
        &self,
        _c: &mut Converter,
        _sought: Sought,
        _is_jsonb: bool,
        _elem: F,
        _array: F,
    ) -> R {
        Err(unsupported(
            "a column or a number sought in a JSON value",
            self.as_dyn(),
        ))
    }

    /// Whether membership in a `dyn` JSON value has a form; where it has
    /// none, `in` is written, or refused, as membership in a JSON list.
    fn supports_dyn_membership(&self) -> bool {
        self.json_type_names().is_some()
    }

    /// Whether `k in m`, for a `map` value held in JSON, is one function
    /// call, which takes `NOT` with no parentheses.
    fn dyn_map_membership_is_call(&self) -> bool {
        false
    }

    /// The names the dialect's JSON type function gives an array and an
    /// object; `None` where there is no membership in a JSON value.
    fn json_type_names(&self) -> Option<(&'static str, &'static str)> {
        None
    }

    /// The JSON type of the value `value` writes, the value at `keys` in
    /// `base`: `JSON_TYPE(X)`.
    fn write_json_type_of(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        _base: F,
        _keys: &[Step],
        value: F,
    ) -> R {
        c.w("JSON_TYPE(");
        value(c)?;
        c.w(")");
        Ok(())
    }

    /// Writes the JSON type of the element of a comprehension over a JSON
    /// list bound to `iter_var`, named as [`SqlDialect::json_type_names`]
    /// names them, and returns true; false, with nothing written, where the
    /// element's type is read from its value. SQLite's `json_each` gives a
    /// string element holding JSON text in `value` as that text, which
    /// `json_type` would parse, so it reads the `type` column.
    fn write_json_element_type(&self, _c: &mut Converter, _iter_var: &str) -> Result<bool, Error> {
        Ok(false)
    }

    /// The test that the element of a comprehension over a JSON list whose
    /// type says nothing of its elements, bound as JSON to `iter_var`, is of
    /// the JSON type `kind`: `jsonb_typeof(r) = 'number'` (SPEC.md, "JSON
    /// key chains", "Loop elements compared with a value").
    /// The test of a JSON type name, as `write_json_type_of` writes it, for
    /// the JSON type `kind`: ` = 'number'`, ` IN ('integer', 'real')`.
    /// `None` where the dialect has none.
    fn json_kind_type_test(&self, _kind: JsonKind) -> Option<&'static str> {
        None
    }

    fn write_json_element_kind_test(
        &self,
        _c: &mut Converter,
        _iter_var: &str,
        _is_jsonb: bool,
        _kind: JsonKind,
    ) -> R {
        Err(unsupported(
            "a comparison of an element of a JSON list whose type is not declared",
            self.as_dyn(),
        ))
    }

    /// The value of such an element read as `kind` (a number, a string or a
    /// boolean), where its JSON type is `kind`: `(r #>> '{}')::numeric`.
    fn write_json_element_kind_value(
        &self,
        _c: &mut Converter,
        _iter_var: &str,
        _kind: JsonKind,
    ) -> R {
        Err(unsupported(
            "a comparison of an element of a JSON list whose type is not declared",
            self.as_dyn(),
        ))
    }

    /// Such an element compared by `sql_op` with the boolean `value`, where
    /// it is a JSON boolean: `(r #>> '{}')::boolean = TRUE`.
    fn write_json_element_bool_comparison(
        &self,
        c: &mut Converter,
        iter_var: &str,
        sql_op: &str,
        value: bool,
    ) -> R {
        self.write_json_element_kind_value(c, iter_var, JsonKind::Bool)?;
        c.w(&format!(
            " {sql_op} {}",
            if value { "TRUE" } else { "FALSE" }
        ));
        Ok(())
    }

    /// The test that such an element is JSON null: `jsonb_typeof(r) =
    /// 'null'`.
    fn write_json_element_null_test(&self, c: &mut Converter, iter_var: &str, is_jsonb: bool) -> R {
        let _ = (c, iter_var, is_jsonb);
        Err(unsupported(
            "a comparison of an element of a JSON list whose type is not declared",
            self.as_dyn(),
        ))
    }

    /// The test that the parent of a `has()` read through a list index that
    /// reads nothing is an object, with `NULL` for the read: `jsonb_typeof(NULL)
    /// = 'object'`; on Spark, which tests the parent by reading it,
    /// `NULL IS NOT NULL`.
    fn write_json_nothing_object_test(&self, c: &mut Converter, is_jsonb: bool) -> R {
        self.write_json_object_test(
            c,
            &mut |c: &mut Converter| {
                c.w("NULL");
                Ok(())
            },
            &[],
            is_jsonb,
        )
    }

    /// Whether an index into such an element is read under a test that it
    /// is an array, where the dialect's read is not NULL for any other value
    /// and the read does not test it already (SQLite, whose `json_extract`
    /// fails on a string element; PostgreSQL and MySQL test each list they
    /// index).
    fn json_element_index_needs_array_test(&self) -> bool {
        false
    }

    /// Whether [`SqlDialect::write_json_key_membership`] is FALSE, not NULL,
    /// for a NULL key: PostgreSQL's `X->NULL IS NOT NULL`, BigQuery's
    /// `X[NULL] IS NOT NULL` and SQLite's `EXISTS` are.
    fn json_key_membership_is_null_safe(&self) -> bool {
        false
    }

    /// Whether the JSON object `value` writes has the key `elem`, a value
    /// and never a path.
    fn write_json_key_membership(&self, _c: &mut Converter, _elem: F, _value: F) -> R {
        Err(unsupported("membership in a JSON value", self.as_dyn()))
    }

    // --- Dates and times ---

    fn write_duration(&self, c: &mut Converter, value: i128, unit: &str) {
        c.w(&format!("INTERVAL {value} {unit}"));
    }

    fn write_interval(&self, c: &mut Converter, value: F, unit: &str) -> R {
        c.w("INTERVAL ");
        value(c)?;
        c.w(" ");
        c.w(unit);
        Ok(())
    }

    /// An interval whose quantity is a non-negative integer literal.
    fn write_interval_literal(&self, c: &mut Converter, value: &str, unit: &str) -> R {
        let value = value.to_string();
        self.write_interval(
            c,
            &mut |c: &mut Converter| {
                c.w(&value);
                Ok(())
            },
            unit,
        )
    }

    /// A timestamp accessor's field, `part` such as `MONTH` or `DOW`.
    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R;

    /// A duration accessor (`getHours()` ...): the total length of the
    /// duration `d` in units of `micros` microseconds, truncated toward zero
    /// (SPEC.md, "Duration accessors"). PostgreSQL and DuckDB:
    /// `TRUNC(EXTRACT(EPOCH FROM d) / n)`. Only called where
    /// [`SqlDialect::supports_duration_values`].
    fn write_duration_total(&self, c: &mut Converter, d: F, micros: u64) -> R {
        c.w("TRUNC(EXTRACT(EPOCH FROM ");
        d(c)?;
        c.w(")");
        match micros {
            1_000_000 => {}
            m if m < 1_000_000 => c.w(&format!(" * {}", 1_000_000 / m)),
            m => c.w(&format!(" / {}", m / 1_000_000)),
        }
        c.w(")");
        Ok(())
    }

    /// Whether [`SqlDialect::write_duration_total`] is an integer. False for
    /// PostgreSQL (a numeric): as an operand of integer `/` or `%` it is
    /// cast.
    fn duration_total_is_integer(&self) -> bool {
        true
    }

    /// Whether [`SqlDialect::write_duration_total`] writes its duration as a
    /// function argument (`EXTRACT(EPOCH FROM a - b)`), which takes no
    /// parentheses; false where it is an operand of `+`.
    fn duration_total_takes_bare_operand(&self) -> bool {
        true
    }

    fn write_timestamp_arithmetic(&self, c: &mut Converter, op: &str, ts: F, dur: F) -> R {
        ts(c)?;
        c.w(" ");
        c.w(op);
        c.w(" ");
        dur(c)
    }

    fn write_date_arithmetic(&self, c: &mut Converter, op: &str, date: F, dur: F) -> R {
        self.write_timestamp_arithmetic(c, op, date, dur)
    }

    /// `time(s)`: `CAST(s AS TIME)`.
    fn write_time_constructor(&self, c: &mut Converter, value: F) -> R {
        c.w("CAST(");
        value(c)?;
        c.w(" AS TIME)");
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
        match kind {
            DateKind::Date | DateKind::DateTime => self.write_date_arithmetic(c, op, value, dur),
            _ => self.write_timestamp_arithmetic(c, op, value, dur),
        }
    }

    /// Whether a duration outside timestamp arithmetic (either side of
    /// `duration("10s") > duration("9s")`, or `ts1 - ts2`) is a value that
    /// compares by length. False for MySQL, SQLite and OpenSearch (SPEC.md,
    /// "Durations outside timestamp arithmetic").
    fn supports_duration_values(&self) -> bool {
        true
    }

    /// Whether a timestamp may be moved by a conditional of durations, `x +
    /// (CASE ... END)`. False for MySQL, where `CASE ... THEN INTERVAL 1 HOUR`
    /// is a syntax error (SPEC.md, "A timestamp moved by a computed
    /// duration").
    fn supports_conditional_durations(&self) -> bool {
        true
    }

    /// The difference of two timestamps, a duration: the interval `lhs -
    /// rhs`. Where there is no interval value
    /// ([`SqlDialect::supports_duration_values`] is false) it fails (SPEC.md,
    /// "Durations outside timestamp arithmetic").
    fn write_timestamp_difference(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        if !self.supports_duration_values() {
            return Err(Error::UnsupportedDialectFeature(format!(
                "the difference of two timestamps is not supported: {} has no interval value for timestamp - timestamp",
                self.display_name()
            )));
        }
        lhs(c)?;
        c.w(" - ");
        rhs(c)
    }

    /// A CEL timestamp plus or minus `interval()` (the `sql-datetime`
    /// environment). Default: [`SqlDialect::write_temporal_arithmetic`] of a
    /// timestamp. BigQuery overrides it with the operators (SPEC.md,
    /// "Intervals").
    fn write_timestamp_interval_arithmetic(
        &self,
        c: &mut Converter,
        op: &str,
        ts: F,
        interval: F,
    ) -> R {
        self.write_temporal_arithmetic(c, op, DateKind::Timestamp, ts, interval)
    }

    // --- Strings ---

    fn write_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R;

    /// Whether `startsWith`/`endsWith` are written with `LIKE`.
    fn affix_match_uses_like(&self) -> bool {
        true
    }

    fn write_starts_with(&self, _c: &mut Converter, _s: F, _prefix: F, _negated: bool) -> R {
        Err(unsupported("startsWith()", self.as_dyn()))
    }

    fn write_ends_with(&self, _c: &mut Converter, _s: F, _suffix: F, _negated: bool) -> R {
        Err(unsupported("endsWith()", self.as_dyn()))
    }

    fn write_negated_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R {
        c.w("NOT ");
        self.write_contains(c, haystack, needle)
    }

    /// The 1-based position of `needle` in `haystack`, 0 if absent.
    fn write_string_position(&self, c: &mut Converter, needle: F, haystack: F) -> R {
        c.w("POSITION(");
        needle(c)?;
        c.w(" IN ");
        haystack(c)?;
        c.w(")");
        Ok(())
    }

    /// An int argument of `SUBSTRING` that is not an integer literal;
    /// `grouped` where it is subtracted.
    fn write_substring_int(&self, c: &mut Converter, x: F, grouped: bool) -> R {
        if grouped {
            c.w("(");
        }
        x(c)?;
        if grouped {
            c.w(")");
        }
        Ok(())
    }

    /// Whether a non-literal `indexOf` offset is cast where it is added back.
    fn casts_index_of_offset_sum(&self) -> bool {
        false
    }

    fn write_unary_minus(&self, c: &mut Converter, x: F) -> R {
        c.w("-");
        x(c)
    }

    fn write_reverse(&self, c: &mut Converter, x: F) -> R {
        c.w("REVERSE(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    /// Whether `split()` reads its delimiter as a regular expression
    /// (Spark), so that a literal delimiter is written with its
    /// metacharacters escaped.
    fn split_delimiter_is_regex(&self) -> bool {
        false
    }

    fn write_split(&self, c: &mut Converter, s: F, delim: F) -> R;

    /// `s.split(d, n)` for a literal `n` of 2 or more.
    fn write_split_with_limit(&self, c: &mut Converter, s: F, delim: F, limit: i64) -> R;

    /// `s.split(d, 0)` or `s.split(d, 1)`, NULL for a NULL `s`.
    fn write_split_short(&self, c: &mut Converter, s: F, limit: i64) -> R {
        c.w("CASE WHEN ");
        s(c)?;
        c.w(" IS NOT NULL THEN ");
        if limit == 0 {
            self.write_empty_typed_array(c, "text");
        } else {
            self.write_array_literal_open(c);
            s(c)?;
            self.write_array_literal_close(c);
        }
        c.w(" END");
        Ok(())
    }

    /// Whether `s.split(d, limit)` is a `CASE` expression here.
    fn split_with_limit_is_case(&self, limit: i64) -> bool {
        limit >= 0
    }

    fn write_join(&self, c: &mut Converter, array: F, delim: F) -> R;

    /// `format()`, with its format string already normalised to `%s`.
    /// `arg(c, i)` writes argument `i` of `n_args`.
    fn write_format(
        &self,
        c: &mut Converter,
        fmt: &str,
        n_args: usize,
        arg: &mut dyn FnMut(&mut Converter, usize) -> R,
    ) -> R;

    // --- Comprehensions ---

    fn write_unnest(&self, c: &mut Converter, source: F) -> R;

    /// The `FROM` source of a comprehension subquery, binding `iter_var`.
    fn write_comprehension_source(&self, c: &mut Converter, source: F, iter_var: &str) -> R {
        self.write_unnest(c, source)?;
        c.w(" AS ");
        c.w(iter_var);
        Ok(())
    }

    /// The source of a comprehension over a JSON array; `array(c, as_json)`
    /// writes the array.
    fn write_json_array_comprehension_source(
        &self,
        c: &mut Converter,
        array: &mut dyn FnMut(&mut Converter, bool) -> R,
        iter_var: &str,
        _is_jsonb: bool,
        _elements_as_json: bool,
    ) -> R {
        self.write_comprehension_source(c, &mut |c: &mut Converter| array(c, true), iter_var)
    }

    /// A reference to the current element of a comprehension.
    fn write_comprehension_element(&self, c: &mut Converter, iter_var: &str) {
        c.w(iter_var);
    }

    /// Writes the element of a comprehension over a JSON list, bound as a
    /// JSON value, as the text of a scalar, for a comparison (`r == "x"`
    /// beside `"q" in r`), and returns true; false, with nothing written,
    /// where the element is text already.
    fn write_json_element_as_text(&self, _c: &mut Converter, _iter_var: &str) -> bool {
        false
    }

    /// Whether the result of `map()`/`filter()` is read as a derived table
    /// when another comprehension iterates over it (MySQL).
    fn comprehension_result_as_derived_table(&self) -> bool {
        false
    }

    fn write_comprehension_exists(&self, c: &mut Converter, body: F) -> R {
        c.w("EXISTS (SELECT 1 FROM ");
        body(c)?;
        c.w(")");
        Ok(())
    }

    fn write_comprehension_not_exists(&self, c: &mut Converter, body: F) -> R {
        c.w("NOT EXISTS (SELECT 1 FROM ");
        body(c)?;
        c.w(")");
        Ok(())
    }

    /// Whether `exists()` is a predicate on the list itself (OpenSearch).
    fn exists_as_field_predicate(&self) -> bool {
        false
    }

    /// A field of the elements of a list of objects (OpenSearch `nested()`).
    fn write_nested_field(&self, _c: &mut Converter, _field: F, _list: F) -> R {
        Err(unsupported("a field of a list of objects", self.as_dyn()))
    }

    /// The finest duration this dialect keeps, in nanoseconds: a duration
    /// that is not a whole number of it is refused with
    /// `UnsupportedDialectFeature` (SPEC.md, "Durations finer than a
    /// dialect keeps"). Default: a microsecond.
    fn duration_resolution_ns(&self) -> i128 {
        1_000
    }

    /// Whether a comprehension is a higher-order function whose lambda takes
    /// the iteration variable, rather than a subquery over the unnested list
    /// (SPEC.md, "Comprehensions on Spark"): `exists(L, x -> p)`, `forall(L,
    /// x -> p)`, `size(filter(L, x -> p)) = 1`, `transform(L, x -> e)` and
    /// `filter(L, x -> p)`. A list held in JSON is written with
    /// [`SqlDialect::write_json_array_as_list`].
    fn comprehensions_as_lambdas(&self) -> bool {
        false
    }

    /// A JSON array as a native list, the argument of a higher-order
    /// function (see [`SqlDialect::comprehensions_as_lambdas`]).
    fn write_json_array_as_list(&self, _c: &mut Converter, _array: F) -> R {
        Err(unsupported("a JSON array as a list", self.as_dyn()))
    }

    /// Whether `==` and `!=` of two columns have a form (SPEC.md, "NULL
    /// columns"). OpenSearch cannot tell a missing field on either side from
    /// a value.
    fn supports_two_column_equality(&self) -> bool {
        true
    }

    /// Whether a subquery can be a value (`exists_one`, `map`, `filter`).
    fn supports_subquery_expressions(&self) -> bool {
        true
    }

    fn write_array_subquery_open(&self, c: &mut Converter);

    fn write_array_subquery_expr_close(&self, c: &mut Converter);

    // --- Regular expressions ---

    /// An RE2 pattern in the dialect's syntax, and whether it ignores case.
    fn convert_regex(&self, re2: &str) -> Result<(String, bool), Error>;

    // --- Structs ---

    fn write_struct_open(&self, c: &mut Converter);

    fn write_struct_close(&self, c: &mut Converter) {
        c.w(")");
    }

    // --- Validation ---

    /// The longest identifier, in bytes; 0 for no limit.
    fn max_identifier_length(&self) -> usize;

    /// The longest alias, in bytes; 0 for no limit (SPEC.md, "Limits",
    /// "Identifier length"). An iteration variable is written as an alias,
    /// never as a column, so it meets this limit and not the column limit: a
    /// CEL name past it is refused, and the base of a longer generated name
    /// is truncated to leave room for its suffix.
    fn max_alias_length(&self) -> usize {
        self.max_identifier_length()
    }

    /// The words a plain name must not be, SPEC.md's list for the dialect
    /// (appendix "Reserved words", `crate::reserved`), and their label in
    /// messages. Field names, column names and iteration variables are all
    /// checked against this list, and no other.
    fn reserved_words(&self) -> (&'static [&'static str], &'static str);

    /// Validates an iteration variable where its comprehension binds it:
    /// the alias limit and the field-name rules (characters, reserved
    /// words), before any dialect-specific form, so even a name the body
    /// never reads or the SQL never writes is checked.
    fn validate_iteration_variable(&self, name: &str) -> R {
        let (reserved, label) = self.reserved_words();
        util::validate_iteration_variable(name, self.max_alias_length(), reserved, label)
    }

    /// The longest column name, in bytes; 0 for no limit (SPEC.md,
    /// "Limits", "Column names"). A field name, the SQL name of a variable's
    /// column after column aliases or a field of a row-typed variable, past
    /// it is refused. A plain name is ASCII, so bytes and characters agree.
    fn max_column_name_length(&self) -> usize;

    /// Validates a field name (a nested field).
    fn validate_field_name(&self, name: &str) -> R {
        self.validate_column_name(name)
    }

    /// Validates a name written as a column: a plain name within the
    /// dialect's column-name limit, not on the dialect's list of reserved
    /// words.
    fn validate_column_name(&self, name: &str) -> R {
        let (reserved, _) = self.reserved_words();
        util::validate_sql_field_name(name, reserved, "SQL", self.max_column_name_length())
    }

    /// Validates a key of a JSON value. A key is data inside a quoted string
    /// or JSON path, not a field name (SPEC.md, "Reserved words", "JSON
    /// keys"): no reserved word and no column-name limit applies to it. It
    /// must still be a plain name, since it is written inside the path. A
    /// dialect that writes a key bare (OpenSearch) checks it as a field name.
    fn validate_key_name(&self, name: &str) -> R {
        util::validate_json_key(name)
    }

    /// Checks a list index as a step of a JSON path (SPEC.md, "JSON key
    /// chains", "A chain after a list index"); OpenSearch has none.
    fn validate_path_index(&self) -> R {
        Ok(())
    }

    // --- Capabilities ---

    #[allow(dead_code)] // Part of the dialect description; not read by the converter.
    fn supports_native_arrays(&self) -> bool;

    #[allow(dead_code)] // Part of the dialect description; not read by the converter.
    fn supports_jsonb(&self) -> bool;

    /// `self` as a trait object, for the default methods' messages.
    fn as_dyn(&self) -> &dyn SqlDialect;
}
