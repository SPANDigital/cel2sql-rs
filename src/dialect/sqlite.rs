//! SQLite.

use super::{DateKind, F, R, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::util;

/// SQLite 3.38 and later, with its JSON functions. Lists are JSON text.
pub(crate) struct Sqlite;

/// SQLite's keywords.
const RESERVED: &[&str] = &[
    "abort",
    "action",
    "add",
    "after",
    "all",
    "alter",
    "always",
    "analyze",
    "and",
    "as",
    "asc",
    "attach",
    "autoincrement",
    "before",
    "begin",
    "between",
    "by",
    "cascade",
    "case",
    "cast",
    "check",
    "collate",
    "column",
    "commit",
    "conflict",
    "constraint",
    "create",
    "cross",
    "current",
    "current_date",
    "current_time",
    "current_timestamp",
    "database",
    "default",
    "deferrable",
    "deferred",
    "delete",
    "desc",
    "detach",
    "distinct",
    "do",
    "drop",
    "each",
    "else",
    "end",
    "escape",
    "except",
    "exclude",
    "exclusive",
    "exists",
    "explain",
    "fail",
    "filter",
    "first",
    "following",
    "for",
    "foreign",
    "from",
    "full",
    "generated",
    "glob",
    "group",
    "groups",
    "having",
    "if",
    "ignore",
    "immediate",
    "in",
    "index",
    "indexed",
    "initially",
    "inner",
    "insert",
    "instead",
    "intersect",
    "into",
    "is",
    "isnull",
    "join",
    "key",
    "last",
    "left",
    "like",
    "limit",
    "match",
    "materialized",
    "natural",
    "no",
    "not",
    "nothing",
    "notnull",
    "null",
    "nulls",
    "of",
    "offset",
    "on",
    "or",
    "order",
    "others",
    "outer",
    "over",
    "partition",
    "plan",
    "pragma",
    "preceding",
    "primary",
    "query",
    "raise",
    "range",
    "recursive",
    "references",
    "regexp",
    "reindex",
    "release",
    "rename",
    "replace",
    "restrict",
    "returning",
    "right",
    "rollback",
    "row",
    "rows",
    "savepoint",
    "select",
    "set",
    "table",
    "temp",
    "temporary",
    "then",
    "ties",
    "to",
    "transaction",
    "trigger",
    "true",
    "unbounded",
    "union",
    "unique",
    "update",
    "using",
    "vacuum",
    "values",
    "view",
    "virtual",
    "when",
    "where",
    "window",
    "with",
    "without",
];

fn unsupported(what: &str) -> Error {
    Error::UnsupportedDialectFeature(format!("{what} is not supported by SQLite"))
}

/// The plural unit of a `date()` modifier: `days`.
fn modifier_unit(unit: &str) -> String {
    let lower = unit.to_ascii_lowercase();
    let singular = lower.strip_suffix('s').unwrap_or(&lower);
    format!("{singular}s")
}

/// A literal modifier as `write_duration` writes it: `'+1 hours'`.
fn is_signed_modifier(m: &str) -> bool {
    let b = m.as_bytes();
    b.len() >= 3
        && b[0] == b'\''
        && matches!(b[1], b'+' | b'-')
        && b[b.len() - 1] == b'\''
        && !m[2..m.len() - 1].contains('\'')
}

/// `||' <unit>'` at the end of `m`: the text before it.
fn strip_unit_suffix(m: &str) -> Option<&str> {
    let body = m.strip_suffix('\'')?;
    let at = body.rfind("||' ")?;
    let unit = &body[at + 4..];
    (!unit.is_empty() && unit.bytes().all(|b| b.is_ascii_lowercase())).then_some(&m[..at])
}

/// `'+'||<digits>||' <unit>'`: the digits and the `||' <unit>'` part.
fn plus_literal_interval(m: &str) -> Option<(&str, &str)> {
    let rest = m.strip_prefix("'+'||")?;
    let head = strip_unit_suffix(rest)?;
    (!head.is_empty() && head.bytes().all(|b| b.is_ascii_digit()))
        .then(|| (head, &rest[head.len()..]))
}

/// `(<quantity>)||' <unit>'`.
fn is_quantity_interval(m: &str) -> bool {
    strip_unit_suffix(m).is_some_and(|head| head.starts_with('(') && head.ends_with(')'))
}

/// Opens the form of a timestamp with a fraction of a second: a timestamp
/// literal with one (`write_timestamp_literal_cast`), and arithmetic on such
/// a value (`keep_fraction`).
const FRACTIONAL_OPEN: &str = "strftime('%Y-%m-%d %H:%M:%f', ";
/// Arithmetic on a fractional timestamp whose sum may be a whole second.
const ROUNDED_FRACTIONAL_OPEN: &str = "replace(strftime('%Y-%m-%d %H:%M:%f', ";

/// How a timestamp operand is written in the fractional form.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FractionalForm {
    /// One `strftime('%Y-%m-%d %H:%M:%f', ...)` call.
    Exact,
    /// One `replace(strftime(...), '.000', '')` call.
    Rounded,
}

/// Whether the first parenthesis of `sql` closes at its end. Parentheses in
/// quoted text do not count.
fn closes_at_end(sql: &str) -> bool {
    let mut depth = 0i32;
    let mut in_quote = false;
    for (i, b) in sql.bytes().enumerate() {
        match b {
            // '' inside quoted text toggles twice.
            b'\'' => in_quote = !in_quote,
            _ if in_quote => {}
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i == sql.len() - 1;
                }
            }
            _ => {}
        }
    }
    false
}

/// The fractional form `sql` is written in, if it is one call in it.
fn fractional_form(sql: &str) -> Option<FractionalForm> {
    if !closes_at_end(sql) {
        None
    } else if sql.starts_with(FRACTIONAL_OPEN) {
        Some(FractionalForm::Exact)
    } else if sql.starts_with(ROUNDED_FRACTIONAL_OPEN) {
        Some(FractionalForm::Rounded)
    } else {
        None
    }
}

/// A literal modifier of a whole number of a unit of a second or more:
/// `'+1 seconds'`, `'-'||1||' days'`. A duration of milliseconds is
/// `'+0.5 seconds'`, and a quantity in parentheses, `(q)||' days'`, may have a
/// fraction (`interval(1.5, SECOND)`, or a parameter).
fn is_whole_modifier(m: &str) -> bool {
    let whole = |digits: &str, unit: &str| {
        !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !unit.is_empty()
            && unit.bytes().all(|b| b.is_ascii_lowercase())
    };
    if let Some(rest) = m.strip_prefix("'+'||").or_else(|| m.strip_prefix("'-'||")) {
        return rest
            .strip_suffix('\'')
            .and_then(|r| r.split_once("||' "))
            .is_some_and(|(digits, unit)| whole(digits, unit));
    }
    m.strip_prefix("'+")
        .or_else(|| m.strip_prefix("'-"))
        .and_then(|r| r.strip_suffix('\''))
        .and_then(|r| r.split_once(' '))
        .is_some_and(|(digits, unit)| whole(digits, unit))
}

/// Rewrites `datetime(x, m)`, written from `open` on, so that it keeps the
/// fraction of a second of an `x` (from `value_start`) written in the
/// fractional form: a timestamp literal with a fraction or arithmetic on one.
/// The sum is then `strftime('%Y-%m-%d %H:%M:%f', x, m)`, whose text compares
/// as a literal with that fraction does (conformance SPEC.md, "Timestamp
/// literals"). A literal modifier of a whole number of seconds or more keeps
/// the literal's fraction; one that may not (`'+0.5 seconds'`, a quantity in
/// parentheses) can land on a whole second, which strftime writes as `.000`
/// and which equals no whole-second literal (`datetime(s)`), so that sum is
/// `replace(strftime(...), '.000', '')`: a timestamp's text holds no other
/// `.`. Any other `x` keeps `datetime(x, m)`, as the suite asserts (SPEC.md,
/// "Intervals").
fn keep_fraction(
    c: &mut Converter,
    form: FractionalForm,
    open: usize,
    value_start: usize,
    modifier_start: usize,
) {
    let rest = c.take_from(value_start);
    let modifier = &rest[modifier_start - value_start..rest.len() - 1];
    let exact = form == FractionalForm::Exact && is_whole_modifier(modifier);
    c.take_from(open);
    if exact {
        c.w(FRACTIONAL_OPEN);
        c.w(&rest);
    } else {
        c.w(ROUNDED_FRACTIONAL_OPEN);
        c.w(&rest);
        c.w(", '.000', '')");
    }
}

/// `magnitude` units of `10^-scale` seconds as a number of seconds with its
/// fraction, in the fewest digits: `0.1`, `1.5`, `0.000002` (SPEC.md,
/// "Durations").
fn seconds_text(magnitude: i128, scale: u32) -> String {
    let unit = 10i128.pow(scale);
    let whole = magnitude / unit;
    let fraction = format!("{:0width$}", magnitude % unit, width = scale as usize);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    }
}

/// Whether `m` is a literal modifier of a number of seconds with a fraction,
/// as `write_duration` writes a duration under a second: `'+0.1 seconds'`.
fn is_fractional_seconds_modifier(m: &str) -> bool {
    let Some(number) = m
        .strip_prefix("'+")
        .or_else(|| m.strip_prefix("'-"))
        .and_then(|r| r.strip_suffix(" seconds'"))
    else {
        return false;
    };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    number
        .split_once('.')
        .is_some_and(|(whole, fraction)| digits(whole) && digits(fraction))
}

/// A timestamp literal with a fraction finer than a millisecond: SQLite
/// keeps a timestamp's fraction to milliseconds only.
fn check_literal_fraction(text: &str) -> R {
    if super::timestamp_literal_fraction(text)
        .bytes()
        .skip(3)
        .any(|b| b != b'0')
    {
        return Err(unsupported(
            "a timestamp with a fraction of a second finer than a millisecond",
        ));
    }
    Ok(())
}

/// The modifier of the duration `dur` writes, negated for `op` `-`.
fn write_modifier(c: &mut Converter, op: &str, dur: F) -> R {
    let start = c.len();
    dur(c)?;
    if op != "-" {
        return Ok(());
    }
    let m = c.take_from(start);
    if is_signed_modifier(&m) {
        let flipped = if m.as_bytes()[1] == b'+' { "-" } else { "+" };
        c.w(&format!("'{flipped}{}", &m[2..]));
    } else if let Some((digits, suffix)) = plus_literal_interval(&m) {
        c.w(&format!("'-'||{digits}{suffix}"));
    } else if is_quantity_interval(&m) {
        c.w(&format!("-{m}"));
    } else {
        c.w(&format!("REPLACE({m}, '+', '-')"));
    }
    Ok(())
}

impl SqlDialect for Sqlite {
    fn display_name(&self) -> &'static str {
        "SQLite"
    }

    fn as_dyn(&self) -> &dyn SqlDialect {
        self
    }

    fn write_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        c.w(&format!("X'{}'", util::hex(value)));
    }

    fn write_param_placeholder(&self, c: &mut Converter, _index: usize) {
        c.w("?");
    }

    fn write_regex_match(&self, _c: &mut Converter, _t: F, _p: &str, _ci: bool) -> R {
        Err(unsupported("regex"))
    }

    fn write_regex_match_expr(&self, _c: &mut Converter, _t: F, _p: F) -> R {
        Err(unsupported("regex"))
    }

    fn write_null_safe_ne(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" IS NOT ");
        rhs(c)
    }

    fn write_null_safe_eq(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        lhs(c)?;
        c.w(" IS ");
        rhs(c)
    }

    fn write_like_escape(&self, c: &mut Converter) {
        c.w(" ESCAPE '\\'");
    }

    fn write_list_concat(&self, _c: &mut Converter, _lhs: F, _rhs: F) -> R {
        // || joins the texts of two JSON arrays into '[1][2]', not JSON.
        Err(unsupported("list concatenation"))
    }

    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        elem(c)?;
        c.w(" IN (SELECT value FROM json_each(");
        array(c)?;
        c.w("))");
        Ok(())
    }

    fn type_name(&self, cel_type: &str) -> String {
        match cel_type {
            "bool" | "int" | "uint" => "INTEGER",
            "bytes" => "BLOB",
            "double" => "REAL",
            "string" | "timestamp" => "TEXT",
            other => return other.to_ascii_uppercase(),
        }
        .to_string()
    }

    fn write_bool_to_string_cast(&self, c: &mut Converter, x: F, negated: F, nullable: bool) -> R {
        // TRUE is 1 on SQLite; CEL's string(true) is "true". NULL stays NULL.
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

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R {
        x(c)?;
        c.w(" + 0");
        Ok(())
    }

    fn write_epoch_extract(&self, c: &mut Converter, x: F) -> R {
        c.w("CAST(strftime('%s', ");
        x(c)?;
        c.w(") AS INTEGER)");
        Ok(())
    }

    fn write_timestamp_cast(&self, c: &mut Converter, x: F) -> R {
        c.w("datetime(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_timestamp_literal_cast(&self, c: &mut Converter, x: F, text: &str) -> R {
        // datetime() drops the fraction of a second, so getMilliseconds() of
        // timestamp("...T10:00:00.500Z") was 0. strftime's %f keeps
        // milliseconds; a whole second keeps the datetime() form.
        if !super::timestamp_literal_has_fraction(text) {
            return self.write_timestamp_cast(c, x);
        }
        check_literal_fraction(text)?;
        c.w(FRACTIONAL_OPEN);
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn compares_timestamps_by_julian_day(&self) -> bool {
        true
    }

    fn write_timestamp_comparison_operand(
        &self,
        c: &mut Converter,
        value: F,
        shifts: &mut [(&str, F)],
        literal: Option<&str>,
    ) -> R {
        // Text compares as time only when both sides have the same number of
        // fraction digits ('...07.1' < '...07.100'), and datetime(x, m) drops
        // a fraction: julianday(x[, m...]) is exact to the millisecond for
        // any text julianday() reads, a literal with its T and Z included
        // (SPEC.md, "Timestamp comparisons on SQLite").
        if let Some(text) = literal {
            check_literal_fraction(text)?;
        }
        c.w("julianday(");
        value(c)?;
        for (op, dur) in shifts.iter_mut() {
            c.w(", ");
            write_modifier(c, op, &mut **dur)?;
        }
        c.w(")");
        Ok(())
    }

    fn write_array_literal_open(&self, c: &mut Converter) {
        c.w("json_array(");
    }

    fn write_array_literal_close(&self, c: &mut Converter) {
        c.w(")");
    }

    fn list_column_membership_needs_guard(&self) -> bool {
        // x IN (SELECT value FROM json_each(NULL)) is false.
        true
    }

    fn write_list_column_length(&self, c: &mut Converter, list: F) -> R {
        c.w("json_array_length(");
        list(c)?;
        c.w(")");
        Ok(())
    }

    fn write_array_length(&self, c: &mut Converter, _dimension: u32, x: F) -> R {
        c.w("COALESCE(json_array_length(");
        x(c)?;
        c.w("), 0)");
        Ok(())
    }

    fn write_list_index(&self, c: &mut Converter, array: F, index: F) -> R {
        c.w("json_extract(");
        array(c)?;
        // || binds more tightly than + and -: '$[' || i + 1 || ']' is
        // ('$[' || i) + (1 || ']').
        c.w(", '$[' || (");
        index(c)?;
        c.w(") || ']')");
        Ok(())
    }

    fn write_list_index_const(&self, c: &mut Converter, array: F, index: i64) -> R {
        c.w("json_extract(");
        array(c)?;
        c.w(&format!(", '$[{index}]')"));
        Ok(())
    }

    fn write_empty_typed_array(&self, c: &mut Converter, _type_name: &str) {
        c.w("json_array()");
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &str,
        _is_final: bool,
    ) -> R {
        c.w("json_extract(");
        base(c)?;
        c.w(&format!(", '$.{}')", field.replace('\'', "''")));
        Ok(())
    }

    fn write_json_existence(&self, c: &mut Converter, _is_jsonb: bool, field: &str, base: F) -> R {
        c.w("json_type(");
        base(c)?;
        c.w(&format!(", '$.{}') IS NOT NULL", field.replace('\'', "''")));
        Ok(())
    }

    fn write_json_path_existence(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[String],
    ) -> R {
        // json_type is 'null' for a JSON null and NULL only for no value.
        let path = keys
            .iter()
            .map(|k| k.replace('\'', "''"))
            .collect::<Vec<_>>()
            .join(".");
        c.w("json_type(");
        base(c)?;
        c.w(&format!(", '$.{path}') IS NOT NULL"));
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

    fn write_json_null_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[String],
        _is_jsonb: bool,
    ) -> R {
        // json_type of the last key: 'null' for a JSON null, NULL if missing.
        let (last, init) = keys.split_last().expect("at least one key");
        c.w("json_type(");
        if init.is_empty() {
            base(c)?;
        } else {
            self.write_json_path_as_json(c, base, init)?;
        }
        c.w(&format!(", '$.{}') = 'null'", last.replace('\'', "''")));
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
        c.w("EXISTS (SELECT 1 FROM json_each(");
        array(c)?;
        c.w(") WHERE value = ");
        elem(c)?;
        c.w(")");
        Ok(())
    }

    fn write_duration(&self, c: &mut Converter, value: i128, unit: &str) {
        // No interval type: a datetime() modifier with an explicit sign.
        let lower = unit.to_ascii_lowercase();
        let unit = lower.strip_suffix('s').unwrap_or(&lower);
        let sign = if value < 0 { "-" } else { "+" };
        let magnitude = value.abs();
        // A duration under a second is a number of seconds with its
        // fraction: SQLite has no millisecond modifier (SPEC.md, "Durations").
        let text = match unit {
            "millisecond" => format!("{} seconds", seconds_text(magnitude, 3)),
            "microsecond" => format!("{} seconds", seconds_text(magnitude, 6)),
            "nanosecond" => format!("{} seconds", seconds_text(magnitude, 9)),
            _ => format!("{magnitude} {unit}s"),
        };
        c.w(&format!("'{sign}{text}'"));
    }

    fn write_interval(&self, c: &mut Converter, value: F, unit: &str) -> R {
        // The quantity in parentheses, with no sign of its own (SPEC.md,
        // "Intervals").
        c.w("(");
        value(c)?;
        c.w(&format!(")||' {}'", modifier_unit(unit)));
        Ok(())
    }

    fn write_interval_literal(&self, c: &mut Converter, value: &str, unit: &str) -> R {
        c.w(&format!("'+'||{value}||' {}'", modifier_unit(unit)));
        Ok(())
    }

    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R {
        if tz.is_some() {
            // No time zone database; dropping the zone would give UTC silently.
            return Err(unsupported("a timestamp accessor with a time zone"));
        }
        let fmt = match part {
            "YEAR" => "%Y",
            "MONTH" => "%m",
            "DAY" => "%d",
            "HOUR" => "%H",
            "MINUTE" => "%M",
            "SECOND" => "%S",
            "DOY" => "%j",
            "DOW" => "%w",
            "MILLISECONDS" => {
                c.w("CAST(substr(strftime('%f', ");
                x(c)?;
                c.w("), 4) AS INTEGER)");
                return Ok(());
            }
            _ => {
                c.w(&format!("EXTRACT({part} FROM "));
                x(c)?;
                c.w(")");
                return Ok(());
            }
        };
        c.w(&format!("CAST(strftime('{fmt}', "));
        x(c)?;
        c.w(") AS INTEGER)");
        Ok(())
    }

    fn write_time_constructor(&self, c: &mut Converter, value: F) -> R {
        // No TIME type: TIME(s) is the text of the time.
        c.w("TIME(");
        value(c)?;
        c.w(")");
        Ok(())
    }

    fn write_timestamp_arithmetic(&self, c: &mut Converter, op: &str, ts: F, dur: F) -> R {
        self.write_temporal_arithmetic(c, op, DateKind::Timestamp, ts, dur)
    }

    fn write_date_arithmetic(&self, c: &mut Converter, op: &str, date: F, dur: F) -> R {
        self.write_temporal_arithmetic(c, op, DateKind::DateTime, date, dur)
    }

    fn write_temporal_arithmetic(
        &self,
        c: &mut Converter,
        op: &str,
        kind: DateKind,
        value: F,
        dur: F,
    ) -> R {
        // x + m is date(x, m), time(x, m) or datetime(x, m); x - m negates m.
        // datetime() drops a fraction of a second, so arithmetic on a
        // timestamp written in the fractional form keeps that form (see
        // keep_fraction), and so does arithmetic by a modifier with a
        // fraction, '+0.1 seconds', which datetime() would add and drop.
        // This is the form outside a comparison, such as the operand of an
        // accessor; in a comparison of two timestamps each side is
        // julianday(x, m) instead (write_timestamp_comparison_operand).
        let open = c.len();
        let is_datetime = !matches!(kind, DateKind::Date | DateKind::Time);
        c.w(match kind {
            DateKind::Date => "date(",
            DateKind::Time => "time(",
            _ => "datetime(",
        });
        let value_start = c.len();
        value(c)?;
        let form = if is_datetime {
            let value_sql = c.take_from(value_start);
            let form = fractional_form(&value_sql);
            c.w(&value_sql);
            form
        } else {
            None
        };
        c.w(", ");
        let start = c.len();
        write_modifier(c, op, dur)?;
        c.w(")");
        if let Some(form) = form {
            keep_fraction(c, form, open, value_start, start);
        } else if is_datetime {
            let rest = c.take_from(value_start);
            let modifier = &rest[start - value_start..rest.len() - 1];
            if is_fractional_seconds_modifier(modifier) {
                c.take_from(open);
                c.w(FRACTIONAL_OPEN);
            }
            c.w(&rest);
        }
        Ok(())
    }

    fn write_contains(&self, c: &mut Converter, haystack: F, needle: F) -> R {
        c.w("INSTR(");
        haystack(c)?;
        c.w(", ");
        needle(c)?;
        c.w(") > 0");
        Ok(())
    }

    fn write_string_position(&self, c: &mut Converter, needle: F, haystack: F) -> R {
        // POSITION(x IN y) reads "IN y" as a table on SQLite.
        c.w("INSTR(");
        haystack(c)?;
        c.w(", ");
        needle(c)?;
        c.w(")");
        Ok(())
    }

    fn write_reverse(&self, _c: &mut Converter, _x: F) -> R {
        Err(unsupported("reverse()"))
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
        c.w("json_each(");
        source(c)?;
        c.w(")");
        Ok(())
    }

    fn write_comprehension_element(&self, c: &mut Converter, iter_var: &str) {
        c.w(iter_var);
        c.w(".value");
    }

    fn write_array_subquery_open(&self, c: &mut Converter) {
        c.w("(SELECT json_group_array(");
    }

    fn write_array_subquery_expr_close(&self, c: &mut Converter) {
        c.w(")");
    }

    fn convert_regex(&self, _re2: &str) -> Result<(String, bool), Error> {
        Err(unsupported("regex"))
    }

    fn write_struct_open(&self, c: &mut Converter) {
        c.w("json_object(");
    }

    fn max_identifier_length(&self) -> usize {
        0
    }

    fn validate_field_name(&self, name: &str) -> R {
        util::validate_sql_field_name(name, RESERVED, "SQLite", 0)
    }

    fn supports_native_arrays(&self) -> bool {
        false
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}
