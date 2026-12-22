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

/// The index just past the escape whose backslash is at `chars[i]`, a braced
/// argument included: `\p{Greek}`, `\x{41}`.
fn skip_regex_escape(chars: &[char], i: usize) -> usize {
    if matches!(chars.get(i + 1), Some('p' | 'P' | 'x')) && chars.get(i + 2) == Some(&'{') {
        if let Some(k) = (i + 3..chars.len()).find(|&k| chars[k] == '}') {
            return k + 1;
        }
    }
    (i + 2).min(chars.len())
}

/// The index of the `]` that closes the bracket expression opening at
/// `chars[start]`, or `None` if none does. A `]` right after `[` or `[^` is
/// a member, and so are a class such as `[:alpha:]` and an escaped character.
fn regex_bracket_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    if chars.get(i) == Some(&'^') {
        i += 1;
    }
    if chars.get(i) == Some(&']') {
        i += 1;
    }
    while i < chars.len() {
        match chars[i] {
            '\\' => i = skip_regex_escape(chars, i),
            ']' => return Some(i),
            '[' if chars.get(i + 1) == Some(&':') => {
                i = (i + 2..chars.len().saturating_sub(1))
                    .find(|&k| chars[k] == ':' && chars[k + 1] == ']')
                    .map_or(i + 1, |k| k + 2);
            }
            _ => i += 1,
        }
    }
    None
}

/// `pattern` with each piece that matches a character, and holds no group,
/// alternation or quantifier, replaced by the single character `x`.
///
/// The pieces are a bracket expression, from `[` to the `]` that closes it
/// (see `regex_bracket_end`); an escape such as `\(` or `\d`, with its braces
/// for `\p{Greek}` and `\x{41}`; and quoted text, from `\Q` to `\E` or the
/// end. The structural ReDoS checks read the result: a `(`, `)`, `|` or
/// quantifier inside `[...]` is a member of the set, not syntax, and read as
/// syntax it could close a group early and hide a nested quantifier
/// (`([)*a]+)+b` is `([...]+)+b`). An unterminated bracket expression is left
/// as it stands.
pub(crate) fn mask_regex_literals(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i = if chars.get(i + 1) == Some(&'Q') {
                    (i + 2..chars.len().saturating_sub(1))
                        .find(|&j| chars[j] == '\\' && chars[j + 1] == 'E')
                        .map_or(chars.len(), |j| j + 2)
                } else {
                    skip_regex_escape(&chars, i)
                };
                out.push('x');
            }
            '[' => match regex_bracket_end(&chars, i) {
                Some(end) => {
                    out.push('x');
                    i = end + 1;
                }
                None => {
                    out.extend(&chars[i..]);
                    break;
                }
            },
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

/// Whether a quantified group of `masked` (a pattern masked by
/// `mask_regex_literals`) holds a quantifier anywhere in it, the `(a+)+`
/// shape that backtracks catastrophically: `(a+a)+b` too. The `?` of `(?:`
/// and `(?i)` opens a group and is no quantifier.
pub(crate) fn has_nested_quantifier(masked: &str) -> bool {
    let chars: Vec<char> = masked.chars().collect();
    // Per open group: whether it has seen a quantifier.
    let mut stack: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '(' => {
                stack.push(false);
                if chars.get(i + 1) == Some(&'?') {
                    i += 1;
                }
            }
            ')' => {
                if let Some(inner) = stack.pop() {
                    if inner && quantifier_at(&chars, i + 1) {
                        return true;
                    }
                    if inner {
                        if let Some(top) = stack.last_mut() {
                            *top = true;
                        }
                    }
                }
            }
            '*' | '+' | '?' | '{' if quantifier_at(&chars, i) => {
                if let Some(top) = stack.last_mut() {
                    *top = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Whether a group of `masked` (a pattern masked by `mask_regex_literals`)
/// that holds an alternation, at its own level or in a group nested in it,
/// repeats without bound: it is followed by `*`, `+` or a `{n,}` / `{n,m}`
/// repetition.
///
/// `(a|aa)+b`, `(a|(?:aa))+b` and `(x(a|aa))+b` each try every way of
/// splitting a run of `a` among the alternatives. A `|` outside every group
/// (`a|b+`), an alternation in a group that does not repeat (`(?:a|b)c+`),
/// a bounded repetition (`(a|b){3}`, `(a|b)?`) and a brace that opens no
/// counted repetition (`(a|b){red,blue}`, which RE2 reads as literal text)
/// are not refused. The masking makes a `|` in a bracket expression or after a backslash an
/// ordinary character.
pub(crate) fn has_quantified_alternation(masked: &str) -> bool {
    let chars: Vec<char> = masked.chars().collect();
    // Per open group: whether it holds an alternation.
    let mut stack: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '(' => stack.push(false),
            '|' => {
                if let Some(top) = stack.last_mut() {
                    *top = true;
                }
            }
            ')' => {
                let alternates = stack.pop() == Some(true);
                if alternates && unbounded_repeat_at(&chars, i + 1) {
                    return true;
                }
                // The enclosing group holds the alternation too.
                if let (true, Some(top)) = (alternates, stack.last_mut()) {
                    *top = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Whether `chars[i..]` opens with `*`, `+` or a counted repetition with a
/// comma, `{n,}` or `{n,m}`.
fn unbounded_repeat_at(chars: &[char], i: usize) -> bool {
    match chars.get(i) {
        Some('*' | '+') => true,
        _ => counted_repeat_at(chars, i) == Some(true),
    }
}

/// Whether `chars[i..]` opens with a quantifier: `*`, `+`, `?` or a counted
/// repetition, `{n}`, `{n,}` or `{n,m}`.
fn quantifier_at(chars: &[char], i: usize) -> bool {
    matches!(chars.get(i), Some('*' | '+' | '?')) || counted_repeat_at(chars, i).is_some()
}

/// When `chars[i..]` opens with a counted repetition, `{n}`, `{n,}` or
/// `{n,m}`, whether it has a comma. RE2 reads any other brace, such as
/// `{red,blue}`, `{,3}` or `{2,x}`, as literal text: `None`.
fn counted_repeat_at(chars: &[char], i: usize) -> Option<bool> {
    if chars.get(i) != Some(&'{') {
        return None;
    }
    let digits = |from: usize| {
        chars[from..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
    };
    let mut j = i + 1;
    let n = digits(j);
    if n == 0 {
        return None;
    }
    j += n;
    let comma = chars.get(j) == Some(&',');
    if comma {
        j += 1;
        j += digits(j);
    }
    (chars.get(j) == Some(&'}')).then_some(comma)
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
    // The structural checks read the pattern with each bracket expression,
    // escape and quoted text as one ordinary character (mask_regex_literals).
    let masked = mask_regex_literals(pattern);
    if masked.contains("(?=")
        || masked.contains("(?!")
        || masked.contains("(?<")
        || masked.contains("(?P<")
    {
        return Err(Error::InvalidRegex(format!(
            "pattern contains lookaround or named captures: {re2}"
        )));
    }
    for flag in ["(?i", "(?m", "(?s", "(?x"] {
        if masked.contains(flag) {
            return Err(Error::InvalidRegex(format!(
                "pattern contains inline flags: {re2}"
            )));
        }
    }
    if has_nested_quantifier(&masked) {
        return Err(Error::InvalidRegex(format!(
            "potential ReDoS: nested quantifiers in {re2}"
        )));
    }
    if has_quantified_alternation(&masked) {
        return Err(Error::InvalidRegex(format!(
            "potential ReDoS: quantified alternation in {re2}"
        )));
    }
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    for c in masked.chars() {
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
    let groups = masked.matches('(').count() - masked.matches("(?:").count();
    if groups > MAX_REGEX_GROUPS {
        return Err(Error::InvalidRegex(format!(
            "pattern has {groups} groups, limit is {MAX_REGEX_GROUPS}"
        )));
    }
    Ok((pattern.to_string(), case_insensitive))
}

/// Rewrites the Perl class escapes of an RE2 pattern for PostgreSQL: each
/// one outside a bracket expression (`\d`, `\w`, `\s`, their negations,
/// `\b`, `\B`) becomes its POSIX form. Everything else reaches the engine as
/// written (SPEC.md "Rewriting regular expressions"): other escapes, group
/// openings such as `(?:`, bracket expressions (a `]` first and `[:name:]`
/// included; `[\d-]` is read by the engine itself) and `\Q...\E`.
fn rewrite_class_escapes(pattern: &str) -> String {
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
                    'd' => Some("[[:digit:]]"),
                    'D' => Some("[^[:digit:]]"),
                    'w' => Some("[[:alnum:]_]"),
                    'W' => Some("[^[:alnum:]_]"),
                    's' => Some("[[:space:]]"),
                    'S' => Some("[^[:space:]]"),
                    'b' => Some("\\y"),
                    'B' => Some("\\Y"),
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
    Ok((rewrite_class_escapes(&pattern), ci))
}

/// An RE2 pattern for an engine that reads RE2-like syntax itself (MySQL's
/// ICU, DuckDB and BigQuery's RE2): validated and `(?i)` taken off; the
/// rest is passed through as written.
pub(crate) fn convert_re2_to_native(re2: &str) -> Result<(String, bool), Error> {
    validate_regex_common(re2)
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
    fn patterns_pass_through_but_postgresql_class_escapes() {
        let native = |p: &str| convert_re2_to_native(p).unwrap().0;
        let posix = |p: &str| convert_re2_to_posix(p).unwrap().0;
        // Group openings are never rewritten.
        assert_eq!(native("(?:ab)+c"), "(?:ab)+c");
        assert_eq!(native("^(?:[(?:])"), "^(?:[(?:])");
        assert_eq!(native("\\d\\b"), "\\d\\b");
        assert_eq!(posix("(?:ab)+"), "(?:ab)+");
        // On PostgreSQL the class escapes outside a bracket expression take
        // their POSIX forms; inside one the engine reads them itself.
        assert_eq!(posix("^\\d{3}\\b(?:x)"), "^[[:digit:]]{3}\\y(?:x)");
        assert_eq!(posix("\\Ba\\B"), "\\Ya\\Y");
        assert_eq!(
            posix("\\D\\w\\s\\S"),
            "[^[:digit:]][[:alnum:]_][[:space:]][^[:space:]]"
        );
        assert_eq!(posix("[\\d.](?:\\W)"), "[\\d.](?:[^[:alnum:]_])");
        assert_eq!(posix("[\\d-]"), "[\\d-]");
        assert_eq!(posix("[]\\d]\\d"), "[]\\d][[:digit:]]");
        assert_eq!(posix("[^]\\d]"), "[^]\\d]");
        assert_eq!(posix("[[:alpha:]\\d]\\d"), "[[:alpha:]\\d][[:digit:]]");
        // Escaped backslashes and \Q...\E are copied.
        assert_eq!(posix("\\\\d"), "\\\\d");
        assert_eq!(posix("\\Q\\d\\E\\d"), "\\Q\\d\\E[[:digit:]]");
    }

    #[test]
    fn nested_quantifiers_are_refused() {
        assert!(validate_regex_common("(a+)+").is_err());
        assert!(validate_regex_common("(ab)+").is_ok());
        assert!(validate_regex_common("(?:ab)+").is_ok());
        assert!(validate_regex_common("(?:a+)+").is_err());
        assert!(validate_regex_common("a+").is_ok());
        // A quantifier anywhere in the group, not only before its `)`.
        assert!(validate_regex_common("(a+a)+b").is_err());
        assert!(validate_regex_common("(a*b)*c").is_err());
        // A quantified alternation.
        assert!(validate_regex_common("(a|b)+").is_err());
        assert!(validate_regex_common("(a|b)?c").is_ok());
        // A brace that opens no counted repetition is literal text in RE2,
        // not a quantifier.
        assert!(validate_regex_common("(a{2}b)+").is_err());
        assert!(validate_regex_common("(a{x}b)+").is_ok());
        assert!(validate_regex_common("(a+){x}").is_ok());
    }

    #[test]
    fn the_quantified_alternation_check_follows_nested_groups() {
        for pattern in [
            r"(a|(aa))+b",
            r"((aa)|a)+b",
            r"(x(a|aa))+b",
            r"(a|(?:aa))+b",
            r"(?:a|(?:aa))*b",
            r"(?:(?:aa)|a)+b",
            r"(a|(?:aa)){1,}b",
            r"(a|(aa)){1,}b",
            r"(a|aa){2,}b",
            r"(a|aa){2,5}b",
            r"(a|a)*b",
        ] {
            assert!(
                has_quantified_alternation(&mask_regex_literals(pattern)),
                "{pattern}"
            );
        }
        for pattern in [
            r"(?:ab)+",
            r"(abc)+",
            r"a+b+c+",
            r"(a|b){3}",
            r"(a|b)?",
            r"(?:a|b)c+",
            r"a|b+",
            r"((a)(b))+",
            r"([|]a)+",
            r"(\|a)+",
            // A brace that opens no counted repetition is literal text in RE2.
            r"(a|b){red,blue}",
            r"(a|b){,3}x",
            r"(a|b){x}",
            r"(a|b){2,x}",
        ] {
            assert!(validate_regex_common(pattern).is_ok(), "{pattern}");
            assert!(
                !has_quantified_alternation(&mask_regex_literals(pattern)),
                "{pattern}"
            );
        }
    }

    #[test]
    fn the_mask_reads_bracket_expressions_escapes_and_quotes_as_one_character() {
        for (pattern, want) in [
            (r"([)*a]+)+b", "(x+)+b"),
            (r"([^])a]+)+b", "(x+)+b"),
            (r"([]a)]+)+b", "(x+)+b"),
            (r"([[:alpha:])]+)+b", "(x+)+b"),
            (r"([\])a]+)+b", "(x+)+b"),
            (r"\Q[\E(a+)+]", "x(a+)+]"),
            (r"(\p{L})+", "(x)+"),
            (r"\x{41}\++", "xx+"),
            (r"\Q(a+)+", "x"),
            (r"([a", "([a"), // unterminated: left as it stands
        ] {
            assert_eq!(mask_regex_literals(pattern), want, "{pattern}");
        }
    }
}
