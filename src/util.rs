//! Validation, escaping, number formatting and regex helpers shared by the
//! converter and the dialects.

use crate::error::Error;
use crate::reserved;

/// The longest identifier PostgreSQL accepts.
pub(crate) const MAX_POSTGRESQL_IDENTIFIER_LENGTH: usize = 63;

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

/// Validates a field name against one dialect's rules: its reserved words
/// (SPEC.md, "Reserved words"), and its maximum identifier length (0 for
/// none).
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
    if reserved::contains(reserved, name) {
        return Err(Error::InvalidFieldName(format!(
            "field name '{name}' is a reserved {keyword_label} keyword"
        )));
    }
    Ok(())
}

/// Validates a JSON key written inside a quoted string or JSON path: a
/// plain name, with no reserved words and no length limit (SPEC.md,
/// "Reserved words", "JSON keys").
pub(crate) fn validate_json_key(name: &str) -> Result<(), Error> {
    if name.is_empty() {
        return Err(Error::InvalidFieldName("JSON key cannot be empty".into()));
    }
    if !is_plain_identifier(name) {
        return Err(Error::InvalidFieldName(format!(
            "JSON key '{name}' contains invalid characters"
        )));
    }
    Ok(())
}

/// Validates an iteration variable where its comprehension binds it, whether
/// or not the body reads it and whether or not the dialect's SQL writes it:
/// at most `max_length` bytes, the dialect's limit for an alias (0 for none),
/// a plain identifier, and not one of the dialect's reserved words (SPEC.md,
/// "Limits", "Identifier length").
pub(crate) fn validate_iteration_variable(
    name: &str,
    max_length: usize,
    reserved: &[&str],
    keyword_label: &str,
) -> Result<(), Error> {
    if max_length > 0 && name.len() > max_length {
        return Err(Error::InvalidFieldName(format!(
            "iteration variable '{name}' exceeds {max_length} characters"
        )));
    }
    if !is_plain_identifier(name) {
        return Err(Error::InvalidFieldName(format!(
            "iteration variable '{name}' contains invalid characters"
        )));
    }
    if reserved::contains(reserved, name) {
        return Err(Error::InvalidFieldName(format!(
            "iteration variable '{name}' is a reserved {keyword_label} keyword"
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
/// (see `regex_bracket_end`), and an escape such as `\(` or `\d`, with its
/// braces for `\p{Greek}` and `\x{41}`. Quoted text, `\Q...\E`, is refused
/// before the mask is read (`check_regex_quoted_text`), so `\Q` is one more
/// escape here. The structural ReDoS checks read the result: a `(`, `)`, `|` or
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
                i = skip_regex_escape(&chars, i);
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
/// counted repetition (`(a|b){red,blue}`, which RE2 reads as literal text;
/// `check_regex_braces` refuses it where the engine does not) are not
/// refused here. The masking makes a `|` in a bracket expression or after a backslash an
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

/// When `chars[i..]` opens with a well-formed counted repetition, `{n}`,
/// `{n,}` or `{n,m}`, whether it has a comma. Each number is ASCII digits
/// with no leading zero unless it is `0`. Any other brace is `None`:
/// `check_regex_braces` refuses it, or lets it through as literal text.
fn counted_repeat_at(chars: &[char], i: usize) -> Option<bool> {
    if chars.get(i) != Some(&'{') {
        return None;
    }
    // The end of the number at `from`, if it is one with no leading zero.
    let number = |from: usize| {
        let n = chars[from..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        (n > 0 && !(n > 1 && chars[from] == '0')).then_some(from + n)
    };
    let mut j = number(i + 1)?;
    let comma = chars.get(j) == Some(&',');
    if comma {
        j += 1;
        if chars.get(j).is_some_and(char::is_ascii_digit) {
            j = number(j)?;
        }
    }
    (chars.get(j) == Some(&'}')).then_some(comma)
}

/// How a dialect's regex engine reads a `{` that does not open a
/// well-formed counted repetition (`{n}`, `{n,}`, `{n,m}`): a `{` before
/// text that is not a count, such as `{x}` or `{red,blue}`, or with no
/// closing `}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BraceMode {
    /// RE2 (DuckDB, BigQuery): literal text.
    Literal,
    /// PostgreSQL's ARE: a `{` followed by a character other than a digit
    /// is literal text; one followed by a digit opens a bound, which must be
    /// well formed (`a{x}` matches `a{x}`, `a{2,x}` does not compile).
    LiteralBeforeNonDigit,
    /// Java regular expressions (Spark, OpenSearch) and ICU (MySQL): every
    /// `{` opens a counted repetition, and one that is not well formed does
    /// not compile ("Illegal repetition").
    CountOnly,
}

/// Refuses quoted text, `\Q...\E`, empty or not, anywhere in `pattern`, a
/// bracket expression included. Read as one character, an empty quote hid a
/// quantifier on the group before it: `(a+)\Q\E+b` is `(a+)+b`. An escaped
/// backslash, `\\Q`, is a backslash and then `Q`, and is not one.
pub(crate) fn check_regex_quoted_text(pattern: &str) -> Result<(), String> {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.next() == Some('Q') {
            return Err("quoted text \\Q...\\E is not supported".into());
        }
    }
    Ok(())
}

/// Refuses a backreference, a backslash and a digit 1 to 9, anywhere in
/// `pattern`, a bracket expression included (SPEC.md, "Regular expression
/// safety", rule 6). RE2 has no backreferences: a single digit after a
/// backslash does not compile, and `\12` is an octal escape there where
/// PostgreSQL, ICU and Java read a backreference. An escaped backslash,
/// `\\1`, is a backslash and then `1`.
pub(crate) fn check_regex_backreference(pattern: &str) -> Result<(), String> {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(d @ '1'..='9') = chars.next() {
                return Err(format!("backreference \\{d} is not supported"));
            }
        }
    }
    Ok(())
}

/// Refuses a bracket expression of `pattern` that holds a `[` other than an
/// escaped `\[` (a POSIX class such as `[:alpha:]` included), or the two
/// characters `&&` (SPEC.md, "Regular expression safety", rule 8).
///
/// In RE2 and PostgreSQL's ARE such a `[` is a member of the set and `&&`
/// two members; ICU (MySQL) and Java (Spark, OpenSearch) read `[` as the
/// start of a nested class and `&&` as an intersection, so the set ends
/// elsewhere or means something else. Applied on those dialects only. The
/// bracket expression is read as `regex_bracket_end` reads it; one with no
/// closing `]` runs to the end of the pattern.
pub(crate) fn check_regex_bracket_sets(pattern: &str) -> Result<(), String> {
    let chars: Vec<char> = pattern.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        match chars[i] {
            '\\' => {
                i = skip_regex_escape(&chars, i);
                continue;
            }
            '[' => {}
            _ => {
                i += 1;
                continue;
            }
        }
        let end = regex_bracket_end(&chars, i).unwrap_or(n);
        let mut j = i + 1;
        if j < end && chars[j] == '^' {
            j += 1;
        }
        if j < end && chars[j] == ']' {
            j += 1;
        }
        while j < end {
            match chars[j] {
                '\\' => {
                    j = skip_regex_escape(&chars, j);
                    continue;
                }
                '[' => {
                    return Err("a [ inside a bracket expression opens a nested class on \
                                this dialect; write a literal bracket as \\["
                        .into());
                }
                '&' if chars.get(j + 1) == Some(&'&') => {
                    return Err(
                        "&& inside a bracket expression is an intersection on this dialect".into(),
                    );
                }
                _ => j += 1,
            }
        }
        i = end + 1;
    }
    Ok(())
}

/// Refuses a pattern that does not compile as RE2 ([`re2::re2_syntax_error`],
/// a port of Go's `regexp/syntax`), whatever the dialect's engine (SPEC.md,
/// "Regular expression safety", rule 9).
pub(crate) fn check_re2_syntax(pattern: &str) -> Result<(), String> {
    match crate::re2::re2_syntax_error(pattern) {
        Some(error) => Err(format!("pattern does not compile as RE2: {error}")),
        None => Ok(()),
    }
}

/// Refuses an inline flag group of `masked` (a pattern masked by
/// `mask_regex_literals`, its leading `(?i)` taken off where the dialect
/// takes it off) that the engines read differently.
///
/// Extended mode, `(?x)` alone or with other flags, makes Java and
/// PostgreSQL ignore white space, so `a{1, }` is `a{1,}` there and literal
/// text in RE2, which has no such flag. A flag group with white space in
/// it, `(?x )`, `(?x :...)`, `(? i)` or `(?i x)`, is refused too: Java skips
/// the space once `x` is on, so `(?x )(a+) +b` is `(a+)+b` there. The flag
/// part of a group is every letter, `-` and white space after the `(?`, so
/// an `x` or a space anywhere in it is refused whatever follows. A
/// standalone flag group, such as
/// `(?i)` or `(?U)`, is allowed only at the start: after an atom RE2
/// attaches a quantifier that follows the group to the atom, so
/// `(a+)(?i)+b` is `(a+)+b`, which the nested-quantifier check does not
/// see, and PostgreSQL, MySQL and Java reject the pattern.
pub(crate) fn check_regex_inline_flags(masked: &str) -> Result<(), String> {
    let chars: Vec<char> = masked.chars().collect();
    for i in 0..chars.len().saturating_sub(1) {
        if chars[i] != '(' || chars[i + 1] != '?' {
            continue;
        }
        let n = chars[i + 2..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic() || **c == '-' || is_regex_space(**c))
            .count();
        let flags = &chars[i + 2..i + 2 + n];
        if flags.contains(&'x') {
            return Err("extended mode (?x) is not supported".into());
        }
        if flags.iter().any(|&c| is_regex_space(c)) {
            return Err("white space in an inline flag group is not supported".into());
        }
        let end = chars.get(i + 2 + n);
        if n == 0 || !matches!(end, Some(')' | ':')) {
            continue; // (?:, (?=, (?P<name>, ...
        }
        if end == Some(&')') && i > 0 {
            return Err(
                "an inline flag group such as (?i) is supported only at the start of the pattern"
                    .into(),
            );
        }
    }
    Ok(())
}

/// The white space Java's extended mode skips.
fn is_regex_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b')
}

/// Refuses a `{` of `masked` (a pattern masked by `mask_regex_literals`, so
/// a brace in a bracket expression or after a backslash is not seen) that
/// does not open a well-formed counted repetition, where the engines
/// disagree on it or the dialect's engine rejects it.
///
/// A count with a space or a leading zero (`{1, }`, `{01,2}`) is refused on
/// every dialect: RE2 reads it as literal text, the others as a count or an
/// error. Any other brace (`{x}`, `{red,blue}`, an unclosed `{`) is literal
/// text in RE2 and refused where `braces` says the engine rejects it.
pub(crate) fn check_regex_braces(masked: &str, braces: BraceMode) -> Result<(), String> {
    let chars: Vec<char> = masked.chars().collect();
    for i in 0..chars.len() {
        if chars[i] != '{' || counted_repeat_at(&chars, i).is_some() {
            continue;
        }
        if let Some(text) = ambiguous_count_at(&chars, i) {
            return Err(format!(
                "repetition count {text} has a space or a leading zero, which regex engines \
                 read differently; write it as {{n}}, {{n,}} or {{n,m}}"
            ));
        }
        match braces {
            BraceMode::Literal => {}
            BraceMode::LiteralBeforeNonDigit => {
                if chars.get(i + 1).is_some_and(char::is_ascii_digit) {
                    return Err("a { followed by a digit must open a repetition count \
                                {n}, {n,} or {n,m} on this dialect"
                        .into());
                }
            }
            BraceMode::CountOnly => {
                return Err(
                    "a { must open a repetition count {n}, {n,} or {n,m} on this \
                            dialect; write a literal brace as \\{"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

/// The brace at `chars[i]` when it holds only digits, commas and white
/// space, at least one digit, and a space or a number of more than one
/// digit with a leading zero: `{01,2}`, `{1, }`, `{ 3}`.
fn ambiguous_count_at(chars: &[char], i: usize) -> Option<String> {
    let end = (i + 1..chars.len()).find(|&k| chars[k] == '}')?;
    let body = &chars[i + 1..end];
    let (mut digits, mut space, mut leading_zero) = (false, false, false);
    for (k, &c) in body.iter().enumerate() {
        match c {
            '0'..='9' => {
                digits = true;
                let starts = k == 0 || !body[k - 1].is_ascii_digit();
                if c == '0' && starts && body.get(k + 1).is_some_and(char::is_ascii_digit) {
                    leading_zero = true;
                }
            }
            ',' => {}
            ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b' => space = true,
            _ => return None,
        }
    }
    (digits && (space || leading_zero)).then(|| chars[i..=end].iter().collect())
}

/// The checks every dialect applies to a literal RE2 pattern, and its leading
/// `(?i)` flag taken off. `braces` is how the dialect's engine reads a `{`
/// that opens no counted repetition (`check_regex_braces`); `nested_sets`
/// says that the engine reads `[` and `&&` in a bracket expression as a
/// nested class and an intersection (ICU, Java; `check_regex_bracket_sets`).
/// Returns the pattern and whether it ignores case.
pub(crate) fn validate_regex_common(
    re2: &str,
    braces: BraceMode,
    nested_sets: bool,
) -> Result<(String, bool), Error> {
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
    check_regex_quoted_text(re2).map_err(Error::InvalidRegex)?;
    check_regex_backreference(re2).map_err(Error::InvalidRegex)?;
    let (pattern, case_insensitive) = match re2.strip_prefix("(?i)") {
        Some(rest) => (rest, true),
        None => (re2, false),
    };
    // The structural checks read the pattern with each bracket expression
    // and escape as one ordinary character (mask_regex_literals).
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
    check_regex_inline_flags(&masked).map_err(Error::InvalidRegex)?;
    for flag in ["(?i", "(?m", "(?s", "(?x"] {
        if masked.contains(flag) {
            return Err(Error::InvalidRegex(format!(
                "pattern contains inline flags: {re2}"
            )));
        }
    }
    check_regex_braces(&masked, braces).map_err(Error::InvalidRegex)?;
    if nested_sets {
        check_regex_bracket_sets(pattern).map_err(Error::InvalidRegex)?;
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
    check_re2_syntax(re2).map_err(Error::InvalidRegex)?;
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
    let (pattern, ci) = validate_regex_common(re2, BraceMode::LiteralBeforeNonDigit, false)?;
    Ok((rewrite_class_escapes(&pattern), ci))
}

/// An RE2 pattern for an engine that reads RE2-like syntax itself (MySQL's
/// ICU, DuckDB and BigQuery's RE2): validated and `(?i)` taken off; the
/// rest is passed through as written. `braces` is how the engine reads a
/// `{` that opens no counted repetition, and `nested_sets` whether it reads
/// `[` and `&&` in a bracket expression as a nested class and an
/// intersection (ICU).
pub(crate) fn convert_re2_to_native(
    re2: &str,
    braces: BraceMode,
    nested_sets: bool,
) -> Result<(String, bool), Error> {
    validate_regex_common(re2, braces, nested_sets)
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

/// How deeply the brackets (`(`, `[`, `{`) of the CEL source `expr` nest,
/// and how many `?` (conditionals) it has, outside string and bytes
/// literals and comments. A cheap scan, run before parsing: a stray closing
/// bracket is a syntax error the parser reports.
pub(crate) fn source_nesting(expr: &str) -> (usize, usize) {
    let b = expr.as_bytes();
    let (mut i, mut depth, mut max, mut conditionals) = (0, 0usize, 0usize, 0usize);
    while i < b.len() {
        match b[i] {
            b'(' | b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
                i += 1;
            }
            b')' | b']' | b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'?' => {
                conditionals += 1;
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            q @ (b'"' | b'\'') => {
                // A raw literal has an `r` among the letters just before it.
                let raw = b[..i]
                    .iter()
                    .rev()
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                    .any(|c| matches!(c, b'r' | b'R'));
                let triple = b.get(i + 1) == Some(&q) && b.get(i + 2) == Some(&q);
                i += if triple { 3 } else { 1 };
                while i < b.len() {
                    if b[i] == b'\\' && !raw {
                        i += 2;
                    } else if b[i] == q
                        && (!triple || (b.get(i + 1) == Some(&q) && b.get(i + 2) == Some(&q)))
                    {
                        i += if triple { 3 } else { 1 };
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            _ => i += 1,
        }
    }
    (max, conditionals)
}

/// Whether `s` is one pair of parentheses around the rest, outside string
/// literals.
pub(crate) fn is_single_paren_group(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 2 || b[0] != b'(' || b[b.len() - 1] != b')' {
        return false;
    }
    let mut depth = 0i32;
    let mut in_string = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_string {
            if c == b'\'' {
                if b.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_string = false;
            }
        } else if c == b'\'' {
            in_string = true;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 && i != b.len() - 1 {
                return false;
            }
        }
        i += 1;
    }
    depth == 0 && !in_string
}

/// The columns of `json_each` on SQLite and DuckDB, the hidden ones
/// included.
pub(crate) const JSON_EACH_COLUMNS: &[&str] = &[
    "key", "value", "type", "atom", "id", "parent", "fullkey", "path", "json", "root",
];

/// Whether `s`, written SQL, names one of `columns` (compared without
/// regard to ASCII case) as a bare column: an identifier, plain or in
/// double quotes, outside string literals, not after `.` and not a
/// function name. Inside a subquery such a name is the subquery's own
/// column where it has one of that name (`key`, `value` of `json_each`).
pub(crate) fn names_bare_column(s: &str, columns: &[&str]) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'\'' {
            // A string literal, '' within it.
            i += 1;
            while i < b.len() {
                if b[i] == b'\'' {
                    if b.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        let (start, end, next) = if c == b'"' {
            let Some(len) = s[i + 1..].find('"') else {
                return false;
            };
            (i + 1, i + 1 + len, i + len + 2)
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            (i, j, j)
        } else {
            i += 1;
            continue;
        };
        let qualified = i > 0 && b[i - 1] == b'.';
        let call = s[next..].trim_start().starts_with('(');
        if !qualified
            && !call
            && columns
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&s[start..end]))
        {
            return true;
        }
        i = next;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_nesting_skips_literals_and_comments() {
        assert_eq!(source_nesting("a > 0").0, 0);
        assert_eq!(source_nesting("size([a, (b)]) > {1: 2}.size()").0, 3);
        assert_eq!(source_nesting(r#"a == "(((" && b == '[[['"#).0, 0);
        assert_eq!(source_nesting(r#"a == "\"((" && (b)"#).0, 1);
        assert_eq!(source_nesting(r#"a == r"\" + (b)"#).0, 1);
        assert_eq!(source_nesting(r#"a == """ "( """ + b'''(''' + (c)"#).0, 1);
        assert_eq!(source_nesting("a // (((\n+ (b)").0, 1);
        assert_eq!(source_nesting(")))((").0, 2);
        assert_eq!(source_nesting(r#"a ? "?" : b ? 1 : 2"#), (0, 2));
    }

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
    fn patterns_pass_through_but_postgresql_class_escapes() {
        let native = |p: &str| {
            convert_re2_to_native(p, BraceMode::Literal, false)
                .unwrap()
                .0
        };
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
        // Escaped backslashes are copied; quoted text is refused.
        assert_eq!(posix("\\\\d"), "\\\\d");
        assert!(convert_re2_to_posix("\\Q\\d\\E\\d").is_err());
    }

    #[test]
    fn nested_quantifiers_are_refused() {
        assert!(validate_regex_common("(a+)+", BraceMode::Literal, false).is_err());
        assert!(validate_regex_common("(ab)+", BraceMode::Literal, false).is_ok());
        assert!(validate_regex_common("(?:ab)+", BraceMode::Literal, false).is_ok());
        assert!(validate_regex_common("(?:a+)+", BraceMode::Literal, false).is_err());
        assert!(validate_regex_common("a+", BraceMode::Literal, false).is_ok());
        // A quantifier anywhere in the group, not only before its `)`.
        assert!(validate_regex_common("(a+a)+b", BraceMode::Literal, false).is_err());
        assert!(validate_regex_common("(a*b)*c", BraceMode::Literal, false).is_err());
        // A quantified alternation.
        assert!(validate_regex_common("(a|b)+", BraceMode::Literal, false).is_err());
        assert!(validate_regex_common("(a|b)?c", BraceMode::Literal, false).is_ok());
        // A brace that opens no counted repetition is literal text in RE2,
        // not a quantifier.
        assert!(validate_regex_common("(a{2}b)+", BraceMode::Literal, false).is_err());
        assert!(validate_regex_common("(a{x}b)+", BraceMode::Literal, false).is_ok());
        assert!(validate_regex_common("(a+){x}", BraceMode::Literal, false).is_ok());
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
            assert!(
                validate_regex_common(pattern, BraceMode::Literal, false).is_ok(),
                "{pattern}"
            );
            assert!(
                !has_quantified_alternation(&mask_regex_literals(pattern)),
                "{pattern}"
            );
        }
    }

    #[test]
    fn the_mask_reads_bracket_expressions_and_escapes_as_one_character() {
        for (pattern, want) in [
            (r"([)*a]+)+b", "(x+)+b"),
            (r"([^])a]+)+b", "(x+)+b"),
            (r"([]a)]+)+b", "(x+)+b"),
            (r"([[:alpha:])]+)+b", "(x+)+b"),
            (r"([\])a]+)+b", "(x+)+b"),
            (r"(\p{L})+", "(x)+"),
            (r"\x{41}\++", "xx+"),
            (r"([a", "([a"), // unterminated: left as it stands
        ] {
            assert_eq!(mask_regex_literals(pattern), want, "{pattern}");
        }
    }

    #[test]
    fn a_count_is_digits_with_no_space_or_leading_zero() {
        let chars = |p: &str| p.chars().collect::<Vec<char>>();
        for (p, want) in [
            ("{3}", Some(false)),
            ("{0}", Some(false)),
            ("{10}", Some(false)),
            ("{3,}", Some(true)),
            ("{0,10}", Some(true)),
            ("{01}", None),
            ("{00}", None),
            ("{1,02}", None),
            ("{1, }", None),
            ("{ 1}", None),
            ("{x}", None),
            ("{,3}", None),
        ] {
            assert_eq!(counted_repeat_at(&chars(p), 0), want, "{p}");
        }
    }

    #[test]
    fn a_brace_that_opens_no_count_is_read_as_the_engine_reads_it() {
        use BraceMode::{CountOnly, Literal, LiteralBeforeNonDigit};
        // (pattern, accepted as RE2, as PostgreSQL's ARE, as Java and ICU)
        for (p, re2, are, java) in [
            ("a{3}", true, true, true),
            ("a{3,5}", true, true, true),
            ("(a|b){3}", true, true, true),
            (r"a\{01,2}", true, true, true),
            ("a[{]x", true, true, true),
            ("(a|b){01,2}", false, false, false),
            ("a{01}", false, false, false),
            ("a{00}", false, false, false),
            ("a{1, }", false, false, false),
            ("a{ 1}", false, false, false),
            ("a{1 ,2}", false, false, false),
            ("(a{x}b)+", true, true, false),
            ("(a+){x}", true, true, false),
            ("(a|b){red,blue}", true, true, false),
            ("(a|b){,3}x", true, true, false),
            ("{x}", true, true, false),
            ("a{", true, true, false),
            ("(a|b){2,x}", true, false, false),
            ("a{2", true, false, false),
            ("a{1,2,3}", true, false, false),
        ] {
            for (mode, want) in [
                (Literal, re2),
                (LiteralBeforeNonDigit, are),
                (CountOnly, java),
            ] {
                let got = validate_regex_common(p, mode, false);
                assert_eq!(got.is_ok(), want, "{p} {mode:?}: {got:?}");
            }
        }
    }

    #[test]
    fn a_flag_group_only_at_the_start_and_no_extended_mode() {
        for p in [
            "abc(?i)",
            "(a+)(?i)+b",
            "(a|aa)(?i)+b",
            "a(?U)b",
            "a(?-i)b",
            "(?x)abc",
            "(?x)(a+){1, }b",
            "(?ix)abc",
            "(?x:a b)",
            "a(?x)",
        ] {
            assert!(
                matches!(
                    validate_regex_common(p, BraceMode::Literal, false),
                    Err(Error::InvalidRegex(_))
                ),
                "{p}"
            );
        }
        assert!(
            check_regex_inline_flags("(?x)a")
                .unwrap_err()
                .contains("extended mode")
        );
        assert!(
            check_regex_inline_flags("a(?i)")
                .unwrap_err()
                .contains("only at the start")
        );
        assert!(check_regex_inline_flags("(?i)abc").is_ok());
        assert!(check_regex_inline_flags("(?:ab)+").is_ok());
        assert!(validate_regex_common("(?i)abc", BraceMode::Literal, false).is_ok());
    }

    #[test]
    fn white_space_in_a_flag_group_is_refused() {
        for (p, want) in [
            ("(?x )(a+) +b", "extended mode"),
            ("(?x :(a+) +b)", "extended mode"),
            ("(?i x)a", "extended mode"),
            ("(? i)a", "white space"),
            ("(?i :a)", "white space"),
            ("(?i\t)a", "white space"),
        ] {
            assert!(
                check_regex_inline_flags(p).unwrap_err().contains(want),
                "{p}"
            );
            assert!(
                validate_regex_common(p, BraceMode::Literal, false).is_err(),
                "{p}"
            );
        }
        // A space in a group, not in its flags.
        assert!(validate_regex_common("(?:a b)", BraceMode::Literal, false).is_ok());
    }

    #[test]
    fn quoted_text_is_refused() {
        for p in [
            r"(a+)\Q\E+b",
            r"(a|aa)\Q\E+b",
            r"a\Qb\Ec",
            r"\Q[\E(a+)+]",
            r"\Q(a+)+",
            r"[\Q]\E]",
        ] {
            assert!(
                check_regex_quoted_text(p)
                    .unwrap_err()
                    .contains("quoted text"),
                "{p}"
            );
            assert!(
                validate_regex_common(p, BraceMode::Literal, false).is_err(),
                "{p}"
            );
        }
        // An escaped backslash and then Q.
        assert!(check_regex_quoted_text(r"\\Q").is_ok());
        assert!(validate_regex_common(r"\\Q", BraceMode::Literal, false).is_ok());
    }
}
