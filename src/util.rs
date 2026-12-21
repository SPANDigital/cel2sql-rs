//! Validation, escaping, number formatting and regex helpers shared by the
//! converter and the dialects.

use crate::error::Error;

/// The longest identifier PostgreSQL accepts.
pub(crate) const MAX_POSTGRESQL_IDENTIFIER_LENGTH: usize = 63;

/// Words that cannot be used as a column name without quoting.
const RESERVED_SQL_KEYWORDS: &[&str] = &[
    "all",
    "alter",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "between",
    "by",
    "case",
    "cast",
    "check",
    "column",
    "constraint",
    "create",
    "cross",
    "current",
    "current_date",
    "current_time",
    "current_timestamp",
    "current_user",
    "default",
    "delete",
    "desc",
    "distinct",
    "drop",
    "else",
    "end",
    "except",
    "exists",
    "false",
    "for",
    "foreign",
    "from",
    "full",
    "grant",
    "group",
    "having",
    "in",
    "index",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "join",
    "left",
    "like",
    "limit",
    "not",
    "null",
    "offset",
    "on",
    "or",
    "order",
    "outer",
    "primary",
    "references",
    "right",
    "select",
    "session_user",
    "set",
    "some",
    "table",
    "then",
    "to",
    "true",
    "union",
    "unique",
    "update",
    "user",
    "using",
    "values",
    "when",
    "where",
    "with",
];

/// Whether `name` is a plain SQL identifier: a letter or `_`, then letters,
/// digits and `_`.
pub(crate) fn is_plain_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Validates a field or column name against the shared rules: not empty, at
/// most 63 characters, a plain identifier, and not a reserved word.
pub(crate) fn validate_field_name(name: &str) -> Result<(), Error> {
    validate_sql_field_name(
        name,
        RESERVED_SQL_KEYWORDS,
        "SQL",
        MAX_POSTGRESQL_IDENTIFIER_LENGTH,
    )
}

/// Validates a field name against one dialect's rules: its reserved words,
/// and its maximum identifier length (0 for none).
pub(crate) fn validate_sql_field_name(
    name: &str,
    reserved: &[&str],
    keyword_label: &str,
    max_length: usize,
) -> Result<(), Error> {
    if name.is_empty() {
        return Err(Error::InvalidFieldName("field name cannot be empty".into()));
    }
    if max_length > 0 && name.chars().count() > max_length {
        return Err(Error::InvalidFieldName(format!(
            "field name '{name}' exceeds {max_length} characters"
        )));
    }
    if !is_plain_identifier(name) {
        return Err(Error::InvalidFieldName(format!(
            "field name '{name}' contains invalid characters"
        )));
    }
    let lower = name.to_ascii_lowercase();
    if reserved.contains(&lower.as_str()) {
        return Err(Error::InvalidFieldName(format!(
            "field name '{name}' is a reserved {keyword_label} keyword"
        )));
    }
    Ok(())
}

/// Rejects a string holding a NUL character, which no SQL engine stores.
pub(crate) fn validate_no_null_bytes(value: &str, context: &str) -> Result<(), Error> {
    if value.contains('\0') {
        return Err(Error::InvalidFieldName(format!(
            "{context} cannot contain null bytes"
        )));
    }
    Ok(())
}

/// Escapes the characters that are special in a `LIKE` pattern: `\`, `%`, `_`.
/// The result is a value, not SQL text: quoting it is the dialect's job.
pub(crate) fn escape_like_pattern(pattern: &str) -> String {
    pattern
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// The SQL text of a finite double literal (conformance SPEC.md, "Double
/// literals"): the shortest digits that read back as the same double, with a
/// point when the magnitude is zero or in [1e-4, 1e15), with a lower-case
/// exponent otherwise.
pub(crate) fn format_double(value: f64) -> String {
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let magnitude = value.abs();
    if magnitude == 0.0 {
        return format!("{sign}0.0");
    }
    // `{:e}` gives the shortest round-trip digits: d[.ddd]eX.
    let sci = format!("{magnitude:e}");
    let (mantissa, exponent) = sci.split_once('e').expect("exponent form");
    let exponent: i32 = exponent.parse().expect("exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    if (1e-4..1e15).contains(&magnitude) {
        // Digits before the decimal point.
        let point = exponent + 1;
        let n = digits.len() as i32;
        if point <= 0 {
            return format!("{sign}0.{}{digits}", "0".repeat((-point) as usize));
        }
        if point >= n {
            return format!("{sign}{digits}{}.0", "0".repeat((point - n) as usize));
        }
        let (int_part, frac) = digits.split_at(point as usize);
        return format!("{sign}{int_part}.{frac}");
    }
    let mut out = String::from(sign);
    out.push_str(&digits[..1]);
    if digits.len() > 1 {
        out.push('.');
        out.push_str(&digits[1..]);
    }
    out.push('e');
    out.push_str(&exponent.to_string());
    out
}

/// A finite double as Python's `repr` writes it: positional for a magnitude
/// in [1e-4, 1e16), otherwise `d[.ddd]e±XX` (SQLite's fractional seconds,
/// as the Python library writes them).
pub(crate) fn python_float_repr(value: f64) -> String {
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let magnitude = value.abs();
    if magnitude == 0.0 || (1e-4..1e16).contains(&magnitude) {
        let mut s = format!("{magnitude}");
        if !s.contains('.') {
            s.push_str(".0");
        }
        return format!("{sign}{s}");
    }
    let sci = format!("{magnitude:e}");
    let (mantissa, exponent) = sci.split_once('e').expect("exponent form");
    let exponent: i32 = exponent.parse().expect("exponent");
    let exp_sign = if exponent < 0 { '-' } else { '+' };
    format!("{sign}{mantissa}e{exp_sign}{:02}", exponent.abs())
}

/// Parses a Go-style duration (`time.ParseDuration`): an optional sign, then
/// one or more `<decimal><unit>` terms, or a bare `0`. Returns the value in
/// the largest SQL unit that holds it exactly.
pub(crate) fn parse_duration(text: &str) -> Result<(i128, &'static str), Error> {
    let invalid = || Error::InvalidDuration(format!("cannot parse duration: {text}"));
    let (negative, body) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let mut total: i128 = 0;
    if body != "0" {
        if body.is_empty() {
            return Err(invalid());
        }
        let mut rest = body;
        while !rest.is_empty() {
            let num_len = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            let number = &rest[..num_len];
            rest = &rest[num_len..];
            let (int_part, frac_part) = match number.split_once('.') {
                Some((i, f)) => (i, f),
                None => (number, ""),
            };
            if (int_part.is_empty() && frac_part.is_empty())
                || frac_part.contains('.')
                || (int_part.is_empty() && !number.starts_with('.'))
            {
                return Err(invalid());
            }
            let unit_ns: i128 = [
                ("ns", 1),
                ("us", 1_000),
                ("\u{00b5}s", 1_000),
                ("\u{03bc}s", 1_000),
                ("ms", 1_000_000),
                ("s", 1_000_000_000),
                ("m", 60_000_000_000),
                ("h", 3_600_000_000_000),
            ]
            .iter()
            .find(|(u, _)| {
                rest.starts_with(u)
                    // "m" must not take the "m" of "ms".
                    && !(*u == "m" && rest.starts_with("ms"))
            })
            .map(|(u, ns)| {
                rest = &rest[u.len()..];
                *ns
            })
            .ok_or_else(invalid)?;
            let int_value: i128 = if int_part.is_empty() {
                0
            } else {
                int_part.parse().map_err(|_| invalid())?
            };
            total = total
                .checked_add(int_value.checked_mul(unit_ns).ok_or_else(invalid)?)
                .ok_or_else(invalid)?;
            if !frac_part.is_empty() {
                let frac_value: i128 = frac_part.parse().map_err(|_| invalid())?;
                let scale = 10i128
                    .checked_pow(frac_part.len() as u32)
                    .ok_or_else(invalid)?;
                let numerator = frac_value.checked_mul(unit_ns).ok_or_else(invalid)?;
                if numerator % scale != 0 {
                    return Err(invalid());
                }
                total += numerator / scale;
            }
        }
    }
    let total = if negative { -total } else { total };
    for (ns, unit) in [
        (3_600_000_000_000i128, "HOUR"),
        (60_000_000_000, "MINUTE"),
        (1_000_000_000, "SECOND"),
        (1_000_000, "MILLISECOND"),
        (1_000, "MICROSECOND"),
    ] {
        if total % ns == 0 {
            return Ok((total / ns, unit));
        }
    }
    Ok((total, "NANOSECOND"))
}

const MAX_REGEX_LENGTH: usize = 500;
const MAX_REGEX_GROUPS: usize = 20;
const MAX_REGEX_NESTING: usize = 10;

/// Whether `pattern` has a group holding a quantifier that is itself
/// quantified, such as `(a+)+`: `\([^)]*[+*?]\)[+*?]`.
fn has_nested_quantifier(pattern: &str) -> bool {
    let b = pattern.as_bytes();
    for start in 0..b.len() {
        if b[start] != b'(' {
            continue;
        }
        let mut i = start + 1;
        while i < b.len() && b[i] != b')' {
            i += 1;
        }
        // b[start+1..i] has no ')'; the regex needs a quantifier just before ')'.
        if i < b.len()
            && i > start + 1
            && matches!(b[i - 1], b'+' | b'*' | b'?')
            && i + 1 < b.len()
            && matches!(b[i + 1], b'+' | b'*' | b'?')
        {
            return true;
        }
    }
    false
}

/// The checks every dialect applies to a literal RE2 pattern, and its leading
/// `(?i)` flag taken off. Returns the pattern and whether it ignores case.
pub(crate) fn validate_regex_common(re2: &str) -> Result<(String, bool), Error> {
    if re2.chars().count() > MAX_REGEX_LENGTH {
        return Err(Error::InvalidRegex(format!(
            "pattern length exceeds limit {MAX_REGEX_LENGTH}"
        )));
    }
    if re2.contains('\0') {
        return Err(Error::InvalidRegex(
            "regex patterns cannot contain null bytes".into(),
        ));
    }
    let (pattern, case_insensitive) = match re2.strip_prefix("(?i)") {
        Some(rest) => (rest, true),
        None => (re2, false),
    };
    if pattern.contains("(?=")
        || pattern.contains("(?!")
        || pattern.contains("(?<")
        || pattern.contains("(?P<")
    {
        return Err(Error::InvalidRegex(format!(
            "pattern contains lookaround or named captures: {re2}"
        )));
    }
    for flag in ["(?i", "(?m", "(?s", "(?x"] {
        if pattern.contains(flag) {
            return Err(Error::InvalidRegex(format!(
                "pattern contains inline flags: {re2}"
            )));
        }
    }
    if has_nested_quantifier(pattern) {
        return Err(Error::InvalidRegex(format!(
            "potential ReDoS: nested quantifiers in {re2}"
        )));
    }
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    for c in pattern.chars() {
        match c {
            '(' => {
                depth += 1;
                max_depth = max_depth.max(depth);
            }
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    if max_depth > MAX_REGEX_NESTING {
        return Err(Error::InvalidRegex(format!(
            "pattern nesting depth {max_depth} exceeds limit {MAX_REGEX_NESTING}"
        )));
    }
    let groups = pattern.matches('(').count() - pattern.matches("(?:").count();
    if groups > MAX_REGEX_GROUPS {
        return Err(Error::InvalidRegex(format!(
            "pattern has {groups} groups, limit is {MAX_REGEX_GROUPS}"
        )));
    }
    Ok((pattern.to_string(), case_insensitive))
}

/// Rewrites the group openings and class escapes of an RE2 pattern: each
/// non-capturing group opening `(?:` becomes a plain `(`, and with `posix`
/// each Perl class escape outside a bracket expression (`\d`, `\w`, `\s`,
/// their negations, `\b`, `\B`) becomes its POSIX form. Escaped characters
/// (`\(?:` is an optional `(` and then `:`), bracket expressions (`[(?:]`
/// matches `(`, `?` or `:`) and `\Q...\E` are copied as they are; a class
/// escape inside a bracket expression is read by the engine itself.
fn rewrite_re2(pattern: &str, posix: bool) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                let next = chars[i + 1];
                if next == 'Q' {
                    // Quoted text runs to \E or the end of the pattern.
                    let end = (i + 2..chars.len().saturating_sub(1))
                        .find(|&j| chars[j] == '\\' && chars[j + 1] == 'E')
                        .map_or(chars.len(), |j| j + 2);
                    out.extend(&chars[i..end]);
                    i = end;
                    continue;
                }
                let posix_form = match next {
                    'd' if posix => Some("[[:digit:]]"),
                    'D' if posix => Some("[^[:digit:]]"),
                    'w' if posix => Some("[[:alnum:]_]"),
                    'W' if posix => Some("[^[:alnum:]_]"),
                    's' if posix => Some("[[:space:]]"),
                    'S' if posix => Some("[^[:space:]]"),
                    'b' if posix => Some("\\y"),
                    'B' if posix => Some("\\Y"),
                    _ => None,
                };
                match posix_form {
                    Some(form) => out.push_str(form),
                    None => out.extend([chars[i], next]),
                }
                i += 2;
            }
            '[' => {
                // A bracket expression: a `]` first (after an optional `^`)
                // is a member, as is `[:name:]`; escapes are copied.
                let mut j = i + 1;
                if chars.get(j) == Some(&'^') {
                    j += 1;
                }
                if chars.get(j) == Some(&']') {
                    j += 1;
                }
                while j < chars.len() && chars[j] != ']' {
                    if chars[j] == '\\' {
                        j += 1;
                    } else if chars[j] == '[' && chars.get(j + 1) == Some(&':') {
                        if let Some(k) = (j + 2..chars.len().saturating_sub(1))
                            .find(|&k| chars[k] == ':' && chars[k + 1] == ']')
                        {
                            j = k + 1;
                        }
                    }
                    j += 1;
                }
                let end = (j + 1).min(chars.len());
                out.extend(&chars[i..end]);
                i = end;
            }
            '(' if chars.get(i + 1) == Some(&'?') && chars.get(i + 2) == Some(&':') => {
                out.push('(');
                i += 3;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

/// An RE2 pattern as a PostgreSQL POSIX ERE.
pub(crate) fn convert_re2_to_posix(re2: &str) -> Result<(String, bool), Error> {
    let (pattern, ci) = validate_regex_common(re2)?;
    Ok((rewrite_re2(&pattern, true), ci))
}

/// An RE2 pattern for an engine that reads RE2-like syntax itself (MySQL's
/// ICU, DuckDB and BigQuery's RE2): validated, `(?i)` taken off, and
/// non-capturing groups made plain groups.
pub(crate) fn convert_re2_to_native(re2: &str) -> Result<(String, bool), Error> {
    let (pattern, ci) = validate_regex_common(re2)?;
    Ok((rewrite_re2(&pattern, false), ci))
}

/// `text` as a Java regular expression that matches it literally: each
/// metacharacter is escaped with a backslash.
pub(crate) fn quote_java_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if "\\^$.|?*+()[]{}".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// The lower-case hexadecimal digits of `value`.
pub(crate) fn hex(value: &[u8]) -> String {
    value.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `sql` has white space outside parentheses and quotes: more than
/// one term at its top level (`EXTRACT(MONTH FROM x) - 1`).
pub(crate) fn has_top_level_operator(sql: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for c in sql.chars() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if matches!(c, '\'' | '"' | '`') {
            quote = Some(c);
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
        } else if c.is_whitespace() && depth == 0 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_follow_the_spec_table() {
        let cases: &[(f64, &str)] = &[
            (2.0, "2.0"),
            (-1.0, "-1.0"),
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.5, "1.5"),
            (50000.50, "50000.5"),
            (100000.0, "100000.0"),
            (1e6, "1000000.0"),
            (123456789.5, "123456789.5"),
            (999999999999999.0, "999999999999999.0"),
            (0.0001, "0.0001"),
            (1e15, "1e15"),
            (1e16, "1e16"),
            (1e21, "1e21"),
            (-1.5e16, "-1.5e16"),
            (0.00001, "1e-5"),
            (0.00009999, "9.999e-5"),
            (1.7976931348623157e308, "1.7976931348623157e308"),
            (5e-324, "5e-324"),
            (1.6180339887, "1.6180339887"),
        ];
        for (value, want) in cases {
            assert_eq!(format_double(*value), *want, "{value:?}");
        }
    }

    #[test]
    fn durations_use_the_largest_exact_unit() {
        assert_eq!(parse_duration("10s").unwrap(), (10, "SECOND"));
        assert_eq!(parse_duration("1h1m").unwrap(), (61, "MINUTE"));
        assert_eq!(parse_duration("60m").unwrap(), (1, "HOUR"));
        assert_eq!(parse_duration("-30m").unwrap(), (-30, "MINUTE"));
        assert_eq!(parse_duration("1.5s").unwrap(), (1500, "MILLISECOND"));
        assert_eq!(parse_duration("90s").unwrap(), (90, "SECOND"));
        assert_eq!(parse_duration("0").unwrap(), (0, "HOUR"));
        assert!(parse_duration("1x").is_err());
        assert!(parse_duration("").is_err());
        assert!(parse_duration("1.5ns").is_err());
    }

    #[test]
    fn python_float_repr_matches_python() {
        assert_eq!(python_float_repr(1.5), "1.5");
        assert_eq!(python_float_repr(0.001), "0.001");
        assert_eq!(python_float_repr(1e-9), "1e-09");
        assert_eq!(python_float_repr(1.5e-7), "1.5e-07");
        assert_eq!(python_float_repr(2.0), "2.0");
    }

    #[test]
    fn only_group_openings_are_rewritten() {
        let native = |p: &str| convert_re2_to_native(p).unwrap().0;
        let posix = |p: &str| convert_re2_to_posix(p).unwrap().0;
        assert_eq!(native("(?:ab)+c"), "(ab)+c");
        // A bracket expression holds `(`, `?` and `:` as members.
        assert_eq!(native("[(?:]"), "[(?:]");
        assert_eq!(native("[]()?:]x(?:y)"), "[]()?:]x(y)");
        assert_eq!(native("[^]?:(]"), "[^]?:(]");
        assert_eq!(native("[[:alpha:](?:]"), "[[:alpha:](?:]");
        assert_eq!(native("[\\](?:]"), "[\\](?:]");
        // `\(?:` is an optional `(`, then `:`.
        assert_eq!(native("^\\(?:$"), "^\\(?:$");
        assert_eq!(native("\\\\(?:a)"), "\\\\(a)");
        assert_eq!(native("\\Q(?:\\E(?:a)"), "\\Q(?:\\E(a)");
        // On PostgreSQL the class escapes outside a bracket expression take
        // their POSIX forms; inside one the engine reads them itself.
        assert_eq!(posix("^\\d{3}\\b(?:x)"), "^[[:digit:]]{3}\\y(x)");
        assert_eq!(posix("[\\d.](?:\\W)"), "[\\d.]([^[:alnum:]_])");
        assert_eq!(posix("\\\\d"), "\\\\d");
    }

    #[test]
    fn nested_quantifiers_are_refused() {
        assert!(validate_regex_common("(a+)+").is_err());
        assert!(validate_regex_common("(ab)+").is_ok());
        assert!(validate_regex_common("a+").is_ok());
    }
}
