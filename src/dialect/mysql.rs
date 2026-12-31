//! MySQL.

use super::{F, R, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::util;

/// MySQL 8.0 and later. Lists are JSON arrays.
pub(crate) struct MySql;

/// MySQL's reserved words.
const RESERVED: &[&str] = &[
    "accessible",
    "add",
    "all",
    "alter",
    "analyze",
    "and",
    "as",
    "asc",
    "asensitive",
    "before",
    "between",
    "bigint",
    "binary",
    "blob",
    "both",
    "by",
    "call",
    "cascade",
    "case",
    "change",
    "char",
    "character",
    "check",
    "collate",
    "column",
    "condition",
    "constraint",
    "continue",
    "convert",
    "create",
    "cross",
    "cube",
    "cume_dist",
    "current_date",
    "current_time",
    "current_timestamp",
    "current_user",
    "cursor",
    "database",
    "databases",
    "day_hour",
    "day_microsecond",
    "day_minute",
    "day_second",
    "dec",
    "decimal",
    "declare",
    "default",
    "delayed",
    "delete",
    "dense_rank",
    "desc",
    "describe",
    "deterministic",
    "distinct",
    "distinctrow",
    "div",
    "double",
    "drop",
    "dual",
    "each",
    "else",
    "elseif",
    "empty",
    "enclosed",
    "escaped",
    "except",
    "exists",
    "exit",
    "explain",
    "false",
    "fetch",
    "float",
    "float4",
    "float8",
    "for",
    "force",
    "foreign",
    "from",
    "fulltext",
    "function",
    "generated",
    "get",
    "grant",
    "group",
    "grouping",
    "groups",
    "having",
    "high_priority",
    "hour_microsecond",
    "hour_minute",
    "hour_second",
    "if",
    "ignore",
    "in",
    "index",
    "infile",
    "inner",
    "inout",
    "insensitive",
    "insert",
    "int",
    "int1",
    "int2",
    "int3",
    "int4",
    "int8",
    "integer",
    "interval",
    "into",
    "io_after_gtids",
    "io_before_gtids",
    "is",
    "iterate",
    "join",
    "json_table",
    "key",
    "keys",
    "kill",
    "lag",
    "last_value",
    "lateral",
    "lead",
    "leading",
    "leave",
    "left",
    "like",
    "limit",
    "linear",
    "lines",
    "load",
    "localtime",
    "localtimestamp",
    "lock",
    "long",
    "longblob",
    "longtext",
    "loop",
    "low_priority",
    "master_bind",
    "master_ssl_verify_server_cert",
    "match",
    "maxvalue",
    "mediumblob",
    "mediumint",
    "mediumtext",
    "member",
    "merge",
    "middleint",
    "minute_microsecond",
    "minute_second",
    "mod",
    "modifies",
    "natural",
    "not",
    "no_write_to_binlog",
    "null",
    "numeric",
    "of",
    "on",
    "optimize",
    "optimizer_costs",
    "option",
    "optionally",
    "or",
    "order",
    "out",
    "outer",
    "outfile",
    "over",
    "partition",
    "percent_rank",
    "primary",
    "procedure",
    "purge",
    "range",
    "rank",
    "read",
    "reads",
    "read_write",
    "real",
    "recursive",
    "references",
    "regexp",
    "release",
    "rename",
    "repeat",
    "replace",
    "require",
    "resignal",
    "restrict",
    "return",
    "revoke",
    "right",
    "rlike",
    "row",
    "rows",
    "row_number",
    "schema",
    "schemas",
    "second_microsecond",
    "select",
    "sensitive",
    "separator",
    "set",
    "show",
    "signal",
    "smallint",
    "spatial",
    "specific",
    "sql",
    "sqlexception",
    "sqlstate",
    "sqlwarning",
    "sql_big_result",
    "sql_calc_found_rows",
    "sql_small_result",
    "ssl",
    "starting",
    "stored",
    "straight_join",
    "system",
    "table",
    "terminated",
    "then",
    "tinyblob",
    "tinyint",
    "tinytext",
    "to",
    "trailing",
    "trigger",
    "true",
    "undo",
    "union",
    "unique",
    "unlock",
    "unsigned",
    "update",
    "usage",
    "use",
    "using",
    "utc_date",
    "utc_time",
    "utc_timestamp",
    "values",
    "varbinary",
    "varchar",
    "varcharacter",
    "varying",
    "virtual",
    "when",
    "where",
    "while",
    "window",
    "with",
    "write",
    "xor",
    "year_month",
    "zerofill",
];

fn no_split() -> Error {
    Error::UnsupportedDialectFeature(
        "split() is not supported by MySQL: it has no function that splits a string into an array"
            .into(),
    )
}

/// The keys as one MySQL JSON path body, each `'` doubled.
fn json_path(keys: &[String]) -> String {
    keys.iter()
        .map(|k| k.replace('\'', "''"))
        .collect::<Vec<_>>()
        .join(".")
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

    fn write_json_root_index(&self, c: &mut Converter, base: F, index: i64) -> R {
        base(c)?;
        c.w(&format!("->>'$[{index}]'"));
        Ok(())
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &str,
        is_final: bool,
    ) -> R {
        base(c)?;
        let escaped = field.replace('\'', "''");
        c.w(&if is_final {
            format!("->>'$.{escaped}'")
        } else {
            format!("->'$.{escaped}'")
        });
        Ok(())
    }

    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[String]) -> R {
        // -> and ->> take a column on the left, so a nested access is one path.
        base(c)?;
        c.w(&format!("->>'$.{}'", json_path(keys)));
        Ok(())
    }

    fn write_json_path_as_json(&self, c: &mut Converter, base: F, keys: &[String]) -> R {
        base(c)?;
        c.w(&format!("->'$.{}'", json_path(keys)));
        Ok(())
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
        keys: &[String],
    ) -> R {
        c.w("JSON_CONTAINS_PATH(");
        base(c)?;
        c.w(&format!(", 'one', '$.{}')", json_path(keys)));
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
        c.w(", '$[*]' COLUMNS(value TEXT PATH '$'))");
        Ok(())
    }

    fn write_json_array_length(&self, c: &mut Converter, x: F, _is_jsonb: bool) -> R {
        c.w("JSON_LENGTH(");
        x(c)?;
        c.w(")");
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
        c.w(") = 'NULL'");
        Ok(())
    }

    fn write_json_root_index_null_test(&self, c: &mut Converter, base: F, index: i64) -> R {
        c.w("JSON_TYPE(");
        base(c)?;
        c.w(&format!("->'$[{index}]') = 'NULL'"));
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
        c.w(", '$[*]' COLUMNS(value TEXT PATH '$'))");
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
            ", '$[*]' COLUMNS(value JSON PATH '$')) AS {iter_var}"
        ));
        Ok(())
    }

    fn write_comprehension_element(&self, c: &mut Converter, iter_var: &str) {
        c.w(iter_var);
        c.w(".value");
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

    fn reserved_words(&self) -> (&'static [&'static str], &'static str) {
        (RESERVED, "MySQL")
    }

    fn validate_field_name(&self, name: &str) -> R {
        util::validate_sql_field_name(name, RESERVED, "MySQL", 64)
    }

    fn supports_native_arrays(&self) -> bool {
        false
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}
