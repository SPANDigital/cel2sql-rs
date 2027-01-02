//! SQLite.

use super::{DateKind, F, JsonKind, R, Sought, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::path::Step;
use crate::reserved;
use crate::util;

/// SQLite 3.38 and later, with its JSON functions. Lists are JSON text.
pub(crate) struct Sqlite;

/// SPEC.md's reserved words for the dialect (appendix "Reserved words").
const RESERVED: &[&str] = reserved::SQLITE;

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
/// literal with one (`write_timestamp_literal_cast`), and arithmetic on a
/// timestamp (`write_temporal_arithmetic`).
const FRACTIONAL_OPEN: &str = "strftime('%Y-%m-%d %H:%M:%f', ";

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
    fn has_typed_json_arrays(&self) -> bool {
        false
    }

    fn modulo_operator(&self) -> Option<&'static str> {
        // MOD() is a REAL (MOD(9007199254741025, 4) is 0.0); % takes two
        // INTEGERs and keeps the sign of the dividend.
        Some("%")
    }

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
        c.w(" IN (SELECT value FROM ");
        write_json_each(c, array)?;
        c.w(")");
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

    fn write_timestamp_from_unix_seconds(&self, c: &mut Converter, n: F) -> R {
        // datetime(n) reads n as a Julian day number.
        c.w("datetime(");
        n(c)?;
        c.w(", 'unixepoch')");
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
        unix_seconds: bool,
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
        if unix_seconds {
            // julianday(n) reads n as a Julian day number.
            c.w(", 'unixepoch'");
        }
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

    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        // One path: json_extract of a key holding a string gives its text,
        // which an outer json_extract would read as JSON (SPEC.md, "JSON
        // lists"). A read through an index that reads nothing is NULL.
        if crate::path::reads_nothing(keys) {
            c.w("NULL");
            return Ok(());
        }
        write_path_call(c, "json_extract(", base, keys)?;
        c.w(")");
        Ok(())
    }

    fn write_json_path_as_json(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        self.write_json_path(c, base, keys)
    }

    fn write_json_field_access(
        &self,
        c: &mut Converter,
        base: F,
        field: &Step,
        _is_final: bool,
    ) -> R {
        self.write_json_path(c, base, std::slice::from_ref(field))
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
        keys: &[Step],
    ) -> R {
        // json_type is 'null' for a JSON null and NULL only for no value.
        write_path_call(c, "json_type(", base, keys)?;
        c.w(") IS NOT NULL");
        Ok(())
    }

    /// `EXISTS (... WHERE "$type" IN ('integer', 'real') AND "$value" =
    /// v)` for a number, where `json_each` gives `true` as 1 too, and
    /// `"$type" IN ('text', 'null') AND "$value" IS v` for a column, since
    /// it gives an object or an array as its JSON text.
    fn write_typed_json_array_membership(
        &self,
        c: &mut Converter,
        sought: Sought,
        _is_jsonb: bool,
        elem: F,
        array: F,
    ) -> R {
        c.w("EXISTS (SELECT 1 FROM (SELECT value AS \"$value\", type AS \"$type\" FROM ");
        write_json_each(c, array)?;
        // A number column matches a JSON number by value and a JSON null
        // where it is NULL (`IS`), never `true`, which json_each gives as 1.
        c.w(match sought {
            Sought::Number => ") WHERE \"$type\" IN ('integer', 'real') AND \"$value\" = ",
            Sought::NumberColumn => {
                ") WHERE \"$type\" IN ('integer', 'real', 'null') AND \"$value\" IS "
            }
            _ => ") WHERE \"$type\" IN ('text', 'null') AND \"$value\" IS ",
        });
        elem(c)?;
        c.w(")");
        Ok(())
    }

    fn key_membership_is_null_for_null_key(&self) -> bool {
        false
    }

    fn json_kind_type_test(&self, kind: JsonKind) -> Option<&'static str> {
        Some(match kind {
            JsonKind::Number => " IN ('integer', 'real')",
            JsonKind::String => " = 'text'",
            JsonKind::Bool => " IN ('true', 'false')",
            JsonKind::Array => " = 'array'",
        })
    }

    fn write_json_element_kind_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
        _is_jsonb: bool,
        kind: JsonKind,
    ) -> R {
        c.w(&format!("{iter_var}.\"$type\" "));
        c.w(match kind {
            JsonKind::Number => "IN ('integer', 'real')",
            JsonKind::String => "= 'text'",
            JsonKind::Bool => "IN ('true', 'false')",
            JsonKind::Array => "= 'array'",
        });
        Ok(())
    }

    fn write_json_element_kind_value(
        &self,
        c: &mut Converter,
        iter_var: &str,
        _kind: JsonKind,
    ) -> R {
        c.w(&format!("{iter_var}.\"$value\""));
        Ok(())
    }

    /// `r."$type" = 'true'`: `json_each` gives a boolean as 1 or 0.
    fn write_json_element_bool_comparison(
        &self,
        c: &mut Converter,
        iter_var: &str,
        sql_op: &str,
        value: bool,
    ) -> R {
        c.w(&format!("{iter_var}.\"$type\" {sql_op} '{value}'"));
        Ok(())
    }

    fn write_json_element_null_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
        _is_jsonb: bool,
    ) -> R {
        c.w(&format!("{iter_var}.\"$type\" = 'null'"));
        Ok(())
    }

    fn json_element_index_needs_array_test(&self) -> bool {
        true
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

    /// `r."$type" = 'object'`: `json_each` gives a string element holding
    /// JSON text in `value` as its text, which `json_type(r."$value",
    /// '$.a')` would parse.
    fn write_json_element_object_test(
        &self,
        c: &mut Converter,
        iter_var: &str,
    ) -> Result<bool, Error> {
        c.w(iter_var);
        c.w(".\"$type\" = 'object'");
        Ok(true)
    }

    fn write_json_object_test(
        &self,
        c: &mut Converter,
        base: F,
        parents: &[Step],
        _is_jsonb: bool,
    ) -> R {
        if parents.is_empty() {
            c.w("json_type(");
            base(c)?;
        } else {
            write_path_call(c, "json_type(", base, parents)?;
        }
        c.w(") = 'object'");
        Ok(())
    }

    fn write_json_null_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        _is_jsonb: bool,
    ) -> R {
        // json_type of the path: 'null' for a JSON null, NULL if missing. One
        // path, since json_extract of a key holding a string gives its text,
        // which an outer call would read as JSON.
        if crate::path::reads_nothing(keys) {
            c.w("json_type(NULL) = 'null'");
            return Ok(());
        }
        write_path_call(c, "json_type(", base, keys)?;
        c.w(") = 'null'");
        Ok(())
    }

    fn write_json_number_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        _is_jsonb: bool,
    ) -> Result<bool, Error> {
        write_path_call(c, "json_type(", base, keys)?;
        c.w(") IN ('integer', 'real')");
        Ok(true)
    }

    /// `json_extract(x, '$.n')`, a number already.
    fn write_json_index_number(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        self.write_json_path(c, base, keys)
    }

    fn json_key_membership_is_null_safe(&self) -> bool {
        true
    }

    fn json_type_names(&self) -> Option<(&'static str, &'static str)> {
        Some(("array", "object"))
    }

    /// `json_type(x, '$.a')`: the type of the value at the path, not of the
    /// text `json_extract` gives for a string.
    fn write_json_type_of(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[Step],
        _value: F,
    ) -> R {
        if keys.is_empty() {
            c.w("json_type(");
            base(c)?;
        } else {
            write_path_call(c, "json_type(", base, keys)?;
        }
        c.w(")");
        Ok(())
    }

    /// `r."$type"`, `'array'` or `'object'` for a list or an object element.
    fn write_json_element_type(&self, c: &mut Converter, iter_var: &str) -> Result<bool, Error> {
        c.w(iter_var);
        c.w(".\"$type\"");
        Ok(true)
    }

    fn write_json_key_membership(&self, c: &mut Converter, elem: F, value: F) -> R {
        write_json_each_membership(c, "key", elem, value)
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
        write_json_each_membership(c, "value", elem, array)
    }

    fn duration_resolution_ns(&self) -> i128 {
        // SQLite computes a time to the millisecond: '+0.0015 seconds' adds
        // 2 milliseconds.
        1_000_000
    }

    fn supports_duration_values(&self) -> bool {
        // A duration is a modifier string, which compares as text.
        false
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
        // A timestamp moved by m is strftime('%Y-%m-%d %H:%M:%f', x, m)
        // whatever x and m are, one call per move: datetime() drops the
        // fraction x holds as well as one m adds (SPEC.md, "Durations",
        // "Outside a comparison on SQLite"). In a comparison of two
        // timestamps each side is julianday(x, m) instead
        // (write_timestamp_comparison_operand).
        if kind == DateKind::Timestamp {
            c.w(FRACTIONAL_OPEN);
            value(c)?;
            c.w(", ");
            write_modifier(c, op, dur)?;
            c.w(")");
            return Ok(());
        }
        // A date, time or datetime: x + m is date(x, m), time(x, m) or
        // datetime(x, m); x - m negates m. A modifier with a fraction of a
        // second, '+0.1 seconds', which datetime() would add and drop, takes
        // the fractional form.
        let open = c.len();
        let is_datetime = !matches!(kind, DateKind::Date | DateKind::Time);
        c.w(match kind {
            DateKind::Date => "date(",
            DateKind::Time => "time(",
            _ => "datetime(",
        });
        let value_start = c.len();
        value(c)?;
        c.w(", ");
        let start = c.len();
        write_modifier(c, op, dur)?;
        c.w(")");
        if is_datetime {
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

    /// `(SELECT value AS "$value", type AS "$type" FROM json_each(X))`: the
    /// columns take names no CEL name can be, so that no name read in the
    /// predicate finds them (SPEC.md, "Columns of a loop source").
    fn write_unnest(&self, c: &mut Converter, source: F) -> R {
        c.w("(SELECT value AS \"$value\", type AS \"$type\" FROM ");
        write_json_each(c, source)?;
        c.w(")");
        Ok(())
    }

    fn write_comprehension_element(&self, c: &mut Converter, iter_var: &str) {
        c.w(iter_var);
        c.w(".\"$value\"");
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

    /// SQLite: none ("Limits In SQLite" names no identifier limit).
    fn max_column_name_length(&self) -> usize {
        0
    }

    fn reserved_words(&self) -> (&'static [&'static str], &'static str) {
        (RESERVED, "SQLite")
    }

    fn validate_field_name(&self, name: &str) -> R {
        util::validate_sql_field_name(name, RESERVED, "SQLite", self.max_column_name_length())
    }

    fn supports_native_arrays(&self) -> bool {
        false
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}

/// `json_each(X)`; where `X` reads a column named as one of `json_each`'s
/// own, not qualified, which SQLite would read as its own hidden column,
/// `X` is read through a derived table first: `(SELECT X AS "$json"),
/// json_each("$json")` (SPEC.md, "Columns of a loop source").
fn write_json_each(c: &mut Converter, json: F) -> R {
    if c.json_each_arg_captured {
        c.w("(SELECT ");
        json(c)?;
        c.w(" AS \"$json\"), json_each(\"$json\")");
        return Ok(());
    }
    c.w("json_each(");
    json(c)?;
    c.w(")");
    Ok(())
}

/// Whether `elem` is a `column` (`key` or `value`) of `json_each(json)`:
/// `EXISTS (SELECT 1 FROM (SELECT value AS "$value" FROM json_each(X))
/// WHERE "$value" = 'q')`, the column named as no CEL name can be, so that
/// a value sought that names a column `key` or `value` reads the outer one
/// (SPEC.md, "Columns of a loop source").
fn write_json_each_membership(c: &mut Converter, column: &str, elem: F, json: F) -> R {
    c.w(&format!(
        "EXISTS (SELECT 1 FROM (SELECT {column} AS \"${column}\" FROM "
    ));
    write_json_each(c, json)?;
    c.w(&format!(") WHERE \"${column}\" = "));
    elem(c)?;
    c.w(")");
    Ok(())
}

/// `f` (an open call), `base`, then the path of `keys`: `json_type(x,
/// '$.a.b'`, the call left open; around a computed index the path is
/// `'$.rows[' || (K) || '].a'` (SPEC.md, "Computed list indexes").
fn write_path_call(c: &mut Converter, f: &str, base: F, keys: &[Step]) -> R {
    c.w(f);
    base(c)?;
    c.w(", ");
    crate::path::write_quoted_path(c, keys, crate::path::Concat::Pipes)
}
