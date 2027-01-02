//! Apache Spark SQL.

use super::{F, R, Sought, SqlDialect};
use crate::converter::Converter;
use crate::error::Error;
use crate::path::Step;
use crate::reserved;
use crate::util;

/// Apache Spark SQL (3.x and 4.x), with `?` placeholders and native arrays.
pub(crate) struct Spark;

/// SPEC.md's reserved words for the dialect (appendix "Reserved words").
const RESERVED: &[&str] = reserved::SPARK;

const MAX_PATTERN_LENGTH: usize = 500;
const MAX_GROUPS: usize = 20;
const MAX_NESTING_DEPTH: i32 = 10;

fn invalid(detail: &str) -> Error {
    Error::InvalidRegex(detail.to_string())
}

/// The Spark element type of an element type name, for an empty array.
fn element_type(type_name: &str) -> String {
    if crate::schema::is_text_type(type_name) {
        return "STRING".to_string();
    }
    match type_name.to_ascii_lowercase().as_str() {
        "text" | "string" | "varchar" | "char" => "STRING",
        "int" | "integer" | "bigint" | "int64" | "long" => "BIGINT",
        "double" | "float" | "real" | "float64" => "DOUBLE",
        "boolean" | "bool" => "BOOLEAN",
        "bytes" | "bytea" | "blob" | "binary" => "BINARY",
        _ => return type_name.to_ascii_uppercase(),
    }
    .to_string()
}

/// The flag letters of each `(?flags)` or `(?flags:` group.
fn inline_flag_groups(pattern: &str) -> Vec<&str> {
    let mut groups = Vec::new();
    let mut rest = pattern;
    while let Some(at) = rest.find("(?") {
        let after = &rest[at + 2..];
        let n = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        if n > 0 && matches!(after.as_bytes().get(n), Some(b':' | b')')) {
            groups.push(&after[..n]);
        }
        rest = after;
    }
    groups
}

/// A structural check standing in for compiling the pattern (the Python
/// library compiles it with `re`): no trailing backslash, every bracket
/// expression closed, and balanced parentheses outside them (read on
/// `masked`, the pattern masked by `util::mask_regex_literals`).
fn compiles(chars: &[char], masked: &str) -> bool {
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            if i + 1 == chars.len() {
                return false;
            }
            i += 1;
        }
        i += 1;
    }
    // The mask leaves only an unterminated bracket expression's `[`.
    if masked.contains('[') {
        return false;
    }
    let mut depth = 0i32;
    for ch in masked.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// Validates an RE2 pattern and passes it to Spark unchanged: Java's regex
/// reads `(?i)` itself, so the pattern never ignores case separately.
fn convert_re2_to_spark(pattern: &str) -> Result<(String, bool), Error> {
    let chars: Vec<char> = pattern.chars().collect();
    if chars.len() > MAX_PATTERN_LENGTH {
        return Err(invalid(&format!(
            "pattern length {} exceeds limit of {MAX_PATTERN_LENGTH} characters",
            chars.len()
        )));
    }
    util::check_regex_quoted_text(pattern).map_err(Error::InvalidRegex)?;
    util::check_regex_backreference(pattern).map_err(Error::InvalidRegex)?;
    // Java reads [ and && in a bracket expression as a nested class and an
    // intersection.
    util::check_regex_bracket_sets(pattern).map_err(Error::InvalidRegex)?;
    // The structural checks read the pattern with each bracket expression
    // and escape as one ordinary character: a `)` inside `[...]` does not
    // close a group, and `([)*a]+)+b` is `([...]+)+b`.
    let masked = util::mask_regex_literals(pattern);
    if !compiles(&chars, &masked) {
        return Err(invalid("regex pattern does not compile"));
    }
    if masked.contains("(?=") || masked.contains("(?!") {
        return Err(invalid(
            "lookahead assertions are not supported in Spark regex",
        ));
    }
    if masked.contains("(?<=") || masked.contains("(?<!") {
        return Err(invalid(
            "lookbehind assertions are not supported in Spark regex",
        ));
    }
    if masked.contains("(?P<") {
        return Err(invalid(
            "named capture groups are not supported in Spark regex",
        ));
    }
    // Java's regex rejects a brace that opens no counted repetition.
    util::check_regex_inline_flags(&masked).map_err(Error::InvalidRegex)?;
    util::check_regex_braces(&masked, util::BraceMode::CountOnly).map_err(Error::InvalidRegex)?;
    let masked_chars: Vec<char> = masked.chars().collect();
    if masked_chars
        .windows(2)
        .any(|w| matches!(w[0], '*' | '+') && matches!(w[1], '*' | '+'))
        || util::has_nested_quantifier(&masked)
    {
        return Err(invalid(
            "regex contains catastrophic nested quantifiers that could cause ReDoS",
        ));
    }
    if masked.matches('(').count() > MAX_GROUPS {
        return Err(invalid(&format!(
            "regex contains more than {MAX_GROUPS} capture groups"
        )));
    }
    if util::has_quantified_alternation(&masked) {
        return Err(invalid(
            "regex contains quantified alternation that could cause ReDoS",
        ));
    }
    let (mut depth, mut max_depth) = (0i32, 0i32);
    for ch in masked.chars() {
        match ch {
            '(' => {
                depth += 1;
                max_depth = max_depth.max(depth);
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    if max_depth > MAX_NESTING_DEPTH {
        return Err(invalid(&format!(
            "nesting depth exceeds limit of {MAX_NESTING_DEPTH}"
        )));
    }
    if inline_flag_groups(&masked)
        .iter()
        .any(|flags| flags.chars().any(|f| f != 'i'))
        || masked.contains("(?-")
    {
        return Err(invalid(
            "inline flags other than (?i) are not supported in Spark regex",
        ));
    }
    util::check_re2_syntax(pattern).map_err(Error::InvalidRegex)?;
    Ok((pattern.to_string(), false))
}

/// Whether `s` is an integer literal as written: an optional `-`, then digits.
fn is_integer_literal(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

impl SqlDialect for Spark {
    fn int_division_operator(&self) -> Option<&'static str> {
        // / of two ints is a DOUBLE.
        Some("div")
    }

    fn display_name(&self) -> &'static str {
        "Spark"
    }

    fn as_dyn(&self) -> &dyn SqlDialect {
        self
    }

    fn write_string_literal(&self, c: &mut Converter, value: &str) {
        // A backslash escapes; the quote is written \' because before 4.1 two
        // adjacent quotes end one literal and begin another.
        c.w("'");
        c.w(&value.replace('\\', "\\\\").replace('\'', "\\'"));
        c.w("'");
    }

    fn write_bytes_literal(&self, c: &mut Converter, value: &[u8]) {
        c.w(&format!("X'{}'", util::hex(value).to_ascii_uppercase()));
    }

    fn write_param_placeholder(&self, c: &mut Converter, _index: usize) {
        c.w("?");
    }

    fn write_string_concat(&self, c: &mut Converter, lhs: F, rhs: F) -> R {
        c.w("concat(");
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
        _case_insensitive: bool,
    ) -> R {
        target(c)?;
        c.w(" RLIKE ");
        self.write_string_literal(c, pattern);
        Ok(())
    }

    fn write_regex_match_expr(&self, c: &mut Converter, target: F, pattern: F) -> R {
        target(c)?;
        c.w(" RLIKE ");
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

    fn write_like_escape(&self, c: &mut Converter) {
        c.w(" ESCAPE '\\\\'");
    }

    fn write_array_membership(&self, c: &mut Converter, elem: F, array: F) -> R {
        c.w("array_contains(");
        array(c)?;
        c.w(", ");
        elem(c)?;
        c.w(")");
        Ok(())
    }

    fn json_uint_type(&self) -> Option<&'static str> {
        Some("DECIMAL(20, 0)")
    }

    fn json_uint_division_operator(&self) -> Result<Option<&'static str>, Error> {
        // div of a DECIMAL is a BIGINT, which wraps around above 2^63 - 1.
        Err(Error::UnsupportedDialectFeature(
            "integer division of a JSON uint is not supported by Spark: div of a DECIMAL(20, 0) wraps around above 2^63 - 1".into(),
        ))
    }

    fn type_name(&self, cel_type: &str) -> String {
        match cel_type {
            "bool" => "BOOLEAN",
            "bytes" => "BINARY",
            "double" => "DOUBLE",
            "int" | "uint" => "BIGINT",
            "string" => "STRING",
            other => return other.to_ascii_uppercase(),
        }
        .to_string()
    }

    fn write_cast_to_numeric(&self, c: &mut Converter, x: F) -> R {
        // No postfix :: cast; + 0 coerces a string to a number.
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
        c.w("CAST(");
        x(c)?;
        c.w(" AS TIMESTAMP)");
        Ok(())
    }

    fn write_array_literal_open(&self, c: &mut Converter) {
        c.w("array(");
    }

    fn write_array_literal_close(&self, c: &mut Converter) {
        c.w(")");
    }

    fn write_array_length(&self, c: &mut Converter, dimension: u32, x: F) -> R {
        if dimension > 1 {
            return Err(Error::UnsupportedDialectFeature(format!(
                "the length of a multi-dimensional array (dimension {dimension}) is not supported by Spark"
            )));
        }
        // array_size(NULL) is NULL whatever the settings (size(NULL) is -1
        // without ANSI mode), and stays NULL: a computed list, such as
        // `c ? string_list : ["a"]` or `string_list + ["a"]`, is NULL where
        // CEL fails, and the length of an empty array is 0.
        c.w("array_size(");
        x(c)?;
        c.w(")");
        Ok(())
    }

    fn write_split_length(&self, c: &mut Converter, split: F) -> R {
        // The length of a list is array_size() (Spark 3.3 or later): NULL for
        // a NULL array whatever the settings, where size() is -1 without ANSI
        // mode (SPEC.md, "NULL list columns").
        c.w("array_size(");
        split(c)?;
        c.w(")");
        Ok(())
    }

    fn write_list_index(&self, c: &mut Converter, array: F, index: F) -> R {
        // Spark arrays are 0-indexed. get() is NULL out of range, where L[i]
        // fails the query under ANSI mode (INVALID_ARRAY_INDEX); Spark 3.4+.
        c.w("get(");
        array(c)?;
        c.w(", ");
        index(c)?;
        c.w(")");
        Ok(())
    }

    fn write_list_index_const(&self, c: &mut Converter, array: F, index: i64) -> R {
        c.w("get(");
        array(c)?;
        c.w(&format!(", {index})"));
        Ok(())
    }

    fn write_empty_typed_array(&self, c: &mut Converter, type_name: &str) {
        c.w(&format!(
            "CAST(array() AS ARRAY<{}>)",
            element_type(type_name)
        ));
    }

    fn write_json_path(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        // One path: get_json_object of a key holding a string gives its text,
        // which an outer get_json_object would read as JSON (SPEC.md, "JSON
        // lists"). A read through an index that reads nothing is NULL.
        if crate::path::reads_nothing(keys) {
            c.w("NULL");
            return Ok(());
        }
        write_get_json_object(c, base, keys)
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
        // get_json_object always gives a string.
        self.write_json_path(c, base, std::slice::from_ref(field))
    }

    fn write_json_existence(&self, c: &mut Converter, is_jsonb: bool, field: &str, base: F) -> R {
        self.write_json_path_existence(c, is_jsonb, base, &[Step::Key(field.to_string())])
    }

    /// One key: `array_contains(json_object_keys(x), 'k')`. A path:
    /// ``map_contains_key(from_json(x, 'STRUCT<`a`: MAP<STRING, STRING>>').`a`, 'b')``,
    /// the parent read from the root with a schema that types each key
    /// before the last as a struct field and the parent as a map. `json_object_keys` and the
    /// map list a key whose value is JSON null; a parent that is not an
    /// object, a missing one and a NULL column make the test NULL, which is
    /// CEL's error (SPEC.md "has() on BigQuery and Spark").
    fn write_json_path_existence(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        base: F,
        keys: &[Step],
    ) -> R {
        let quote = |k: &str| k.replace('\'', "''");
        let Some((Step::Key(last), parents)) = keys.split_last() else {
            return Err(Error::InvalidArguments("has() needs a key".into()));
        };
        // After a list index the root is the element, read by
        // get_json_object and parsed by itself, and the test is made only
        // where the parent is there (an object, since get_json_object reads
        // through parsed JSON): other elements of the list are not parsed
        // (SPEC.md, "has() on BigQuery and Spark").
        if let Some(i) = parents.iter().rposition(Step::is_index) {
            let (element, rest) = keys.split_at(i + 1);
            // has(x[i].f): the key is read directly off the element, and
            // json_object_keys of the element read as text lists the keys of
            // a string holding an object (`"{\"b\":null}"`), so there is no
            // exact form (SPEC.md, "has() on BigQuery and Spark").
            if rest.len() == 1 {
                return Err(Error::UnsupportedDialectFeature(
                    "has() of a JSON key read directly off a list element is not supported by Spark"
                        .into(),
                ));
            }
            c.w("CASE WHEN ");
            write_get_json_object(c, &mut *base, parents)?;
            c.w(" IS NOT NULL THEN ");
            self.write_json_path_existence(
                c,
                false,
                &mut |c: &mut Converter| write_get_json_object(c, &mut *base, element),
                rest,
            )?;
            c.w(" END");
            return Ok(());
        }
        if parents.is_empty() {
            c.w("array_contains(json_object_keys(");
            base(c)?;
            c.w(&format!("), '{}')", quote(last)));
            return Ok(());
        }
        // No list index is left among the parents: each is a key.
        let parents: Vec<&str> = parents.iter().filter_map(Step::key).collect();
        c.w("map_contains_key(");
        write_from_json_field(c, base, &parents, "MAP<STRING, STRING>")?;
        c.w(&format!(", '{}')", quote(last)));
        Ok(())
    }

    fn write_json_array_elements(
        &self,
        c: &mut Converter,
        _is_jsonb: bool,
        _as_text: bool,
        x: F,
    ) -> R {
        c.w("EXPLODE(from_json(");
        x(c)?;
        c.w(", 'ARRAY<STRING>'))");
        Ok(())
    }

    fn write_json_array_length(&self, c: &mut Converter, x: F, _is_jsonb: bool) -> R {
        // array_size(NULL) is NULL, so a missing list is not 0 (size(NULL) is
        // -1 without ANSI mode).
        c.w("array_size(from_json(");
        x(c)?;
        c.w(", 'ARRAY<STRING>'))");
        Ok(())
    }

    fn json_has_needs_object_guard(&self) -> bool {
        false
    }

    fn json_has_off_list_element(&self) -> bool {
        false
    }

    /// The parent is tested by reading it: `NULL IS NOT NULL`.
    fn write_json_nothing_object_test(&self, c: &mut Converter, _is_jsonb: bool) -> R {
        c.w("NULL IS NOT NULL");
        Ok(())
    }

    fn json_has_on_loop_element(&self) -> bool {
        false
    }

    fn dyn_map_membership_is_call(&self) -> bool {
        true
    }

    fn supports_dyn_membership(&self) -> bool {
        true
    }

    fn write_json_null_test(
        &self,
        c: &mut Converter,
        base: F,
        keys: &[Step],
        _is_jsonb: bool,
    ) -> R {
        write_variant_null_test(c, base, keys)
    }

    /// No test: ``from_json(x, 'STRUCT<`n`: DOUBLE>').`n` `` is NULL for
    /// anything but a number (a string, null, a missing key).
    fn write_json_number_test(
        &self,
        _c: &mut Converter,
        _base: F,
        _keys: &[Step],
        _is_jsonb: bool,
    ) -> Result<bool, Error> {
        Ok(false)
    }

    fn write_json_index_number(&self, c: &mut Converter, base: F, keys: &[Step]) -> R {
        let keys: Vec<&str> = keys
            .iter()
            .map(|k| {
                k.key().ok_or_else(|| {
                    Error::UnsupportedDialectFeature(
                        "a list index read from an element of a JSON list is not supported by Spark"
                            .into(),
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        write_from_json_field(c, base, &keys, "DOUBLE")
    }

    fn list_index_int_type(&self) -> &'static str {
        "INT"
    }

    /// `CASE WHEN A IS NOT NULL THEN array_contains(A, 'q') ELSE
    /// map_contains_key(M, 'q') END`, `A` and `M` the value read with
    /// `from_json` from the root of the path as `ARRAY<STRING>` and `MAP<STRING,
    /// STRING>`, each NULL for any other value. After a list index the root
    /// is the element, read by `get_json_object`, under the test that the key
    /// after the index is there (SPEC.md, "Membership in a `dyn` value").
    fn write_dyn_membership(
        &self,
        c: &mut Converter,
        _element: Option<&str>,
        sought: Sought,
        object_only: bool,
        top: bool,
        _is_jsonb: bool,
        elem: F,
        base: F,
        keys: &[Step],
        _value: F,
        _list: F,
    ) -> R {
        // A column or a number sought in a value that may be a list:
        // array_contains is NULL for a NULL value, and ARRAY<STRING> reads 1
        // and "1" alike; a number in a map is false (SPEC.md, "JSON lists",
        // "A value sought that is not a string literal").
        if matches!(sought, Sought::Number | Sought::NumberColumn)
            || (sought == Sought::Column && !object_only)
        {
            return Err(Error::UnsupportedDialectFeature(
                "a column or a number sought in a JSON value is not supported by Spark".into(),
            ));
        }
        // A value read at a trailing index: get_json_object gives a string
        // element holding JSON text as that text, as it gives a list.
        if keys.last().is_some_and(Step::is_index) {
            return Err(Error::UnsupportedDialectFeature(
                "membership in a value read at a trailing JSON list index is not supported by Spark"
                    .into(),
            ));
        }
        let (element, rest) = match keys.iter().rposition(Step::is_index) {
            Some(i) => (Some(&keys[..=i]), &keys[i + 1..]),
            None => (None, keys),
        };
        let names: Vec<&str> = rest.iter().filter_map(Step::key).collect();
        let guard = element
            .filter(|_| !rest.is_empty() && !object_only)
            .map(|_| &keys[..keys.len() - rest.len() + 1]);
        if let Some(guard) = guard {
            c.w("CASE WHEN ");
            write_get_json_object(c, &mut *base, guard)?;
            c.w(" IS NOT NULL THEN ");
        }
        let mut root = |c: &mut Converter| match element {
            Some(element) => write_get_json_object(c, &mut *base, element),
            None => base(c),
        };
        // map_contains_key is NULL for a NULL key: a NULL column sought below
        // the top is in no map, NULL still where there is none.
        if object_only {
            let column = sought == Sought::Column && !top;
            if column {
                c.w("CASE WHEN ");
                write_from_json_field(c, &mut root, &names, "MAP<STRING, STRING>")?;
                c.w(" IS NOT NULL THEN CASE WHEN ");
                elem(c)?;
                c.w(" IS NULL THEN FALSE ELSE ");
            }
            c.w("map_contains_key(");
            write_from_json_field(c, &mut root, &names, "MAP<STRING, STRING>")?;
            c.w(", ");
            elem(c)?;
            c.w(")");
            if column {
                c.w(" END END");
            }
            return Ok(());
        }
        c.w("CASE WHEN ");
        write_from_json_field(c, &mut root, &names, "ARRAY<STRING>")?;
        c.w(" IS NOT NULL THEN ");
        // A value sought that may fail is NULL in a list where it does, not
        // FALSE (SPEC.md, "A value sought that is not a string literal").
        let may_fail = sought == Sought::MayFail && !top;
        if may_fail {
            c.w("CASE WHEN ");
            elem(c)?;
            c.w(" IS NOT NULL THEN ");
        }
        if !top {
            c.w("COALESCE(");
        }
        c.w("array_contains(");
        write_from_json_field(c, &mut root, &names, "ARRAY<STRING>")?;
        c.w(", ");
        elem(c)?;
        c.w(")");
        if !top {
            c.w(", FALSE)");
        }
        if may_fail {
            c.w(" END");
        }
        c.w(" ELSE ");
        c.w("map_contains_key(");
        write_from_json_field(c, &mut root, &names, "MAP<STRING, STRING>")?;
        c.w(", ");
        elem(c)?;
        c.w(")");
        c.w(" END");
        if guard.is_some() {
            c.w(" END");
        }
        Ok(())
    }

    fn json_column_membership_is_null_safe(&self) -> bool {
        true
    }

    fn json_array_membership_needs_coalesce(&self) -> bool {
        true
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
        c.w("array_contains(from_json(");
        array(c)?;
        c.w(", 'ARRAY<STRING>'), ");
        elem(c)?;
        c.w(")");
        Ok(())
    }

    fn write_interval(&self, c: &mut Converter, value: F, unit: &str) -> R {
        // INTERVAL <n> <unit> takes only a literal; anything else multiplies a
        // one-unit interval.
        let start = c.len();
        value(c)?;
        let quantity = c.take_from(start);
        if is_integer_literal(&quantity) {
            c.w(&format!("INTERVAL {quantity} {unit}"));
        } else {
            c.w(&format!("({quantity}) * INTERVAL 1 {unit}"));
        }
        Ok(())
    }

    fn duration_total_takes_bare_operand(&self) -> bool {
        false
    }

    fn write_duration_total(&self, c: &mut Converter, d: F, micros: u64) -> R {
        // The same in any session time zone.
        c.w("unix_micros(timestamp_micros(0) + ");
        d(c)?;
        c.w(&format!(") div {micros}"));
        Ok(())
    }

    fn write_extract(&self, c: &mut Converter, part: &str, x: F, tz: Option<F>) -> R {
        let (open, close) = match part {
            // dayofweek() is 1 for Sunday; CEL's is 0.
            "DOW" => ("(dayofweek(".to_string(), ") - 1)"),
            // EXTRACT(SECOND) has the fraction; second() is the whole second.
            "SECOND" => ("second(".to_string(), ")"),
            "MILLISECONDS" => {
                return Err(Error::UnsupportedDialectFeature(
                    "getMilliseconds() is not supported by Spark: EXTRACT has no millisecond field"
                        .into(),
                ));
            }
            _ => (format!("EXTRACT({part} FROM "), ")"),
        };
        c.w(&open);
        // Spark has no AT TIME ZONE: from_utc_timestamp reads the instant in
        // the zone (in a UTC session).
        if let Some(tz) = tz {
            c.w("from_utc_timestamp(");
            x(c)?;
            c.w(", ");
            tz(c)?;
            c.w(")");
        } else {
            x(c)?;
        }
        c.w(close);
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

    fn split_delimiter_is_regex(&self) -> bool {
        // split(str, regex[, limit]) (Spark SQL built-in functions).
        true
    }

    fn write_split(&self, c: &mut Converter, s: F, delim: F) -> R {
        c.w("split(");
        s(c)?;
        c.w(", ");
        delim(c)?;
        c.w(")");
        Ok(())
    }

    fn write_split_with_limit(&self, c: &mut Converter, s: F, delim: F, limit: i64) -> R {
        // split() takes the limit and keeps the rest in the last piece.
        c.w("split(");
        s(c)?;
        c.w(", ");
        delim(c)?;
        c.w(&format!(", {limit})"));
        Ok(())
    }

    fn split_with_limit_is_case(&self, limit: i64) -> bool {
        (0..2).contains(&limit)
    }

    fn write_join(&self, c: &mut Converter, array: F, delim: F) -> R {
        c.w("array_join(");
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
        c.w("format_string(");
        self.write_string_literal(c, fmt);
        for i in 0..n_args {
            c.w(", ");
            arg(c, i)?;
        }
        c.w(")");
        Ok(())
    }

    fn write_unnest(&self, c: &mut Converter, source: F) -> R {
        c.w("EXPLODE(");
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
        _elements_as_json: bool,
    ) -> R {
        // An object element comes out of ARRAY<STRING> as its JSON text.
        self.write_json_array_elements(c, is_jsonb, true, &mut |c: &mut Converter| array(c, true))?;
        c.w(&format!(" AS {iter_var}"));
        Ok(())
    }

    fn comprehensions_as_lambdas(&self) -> bool {
        // A subquery over EXPLODE does not run: AS x names the table, not
        // its column, and the subquery cannot see a column of the outer row
        // (SPEC.md, "Comprehensions on Spark").
        true
    }

    fn write_json_array_in_concat(
        &self,
        c: &mut Converter,
        array: F,
        _is_jsonb: bool,
        number: Option<&str>,
        _column: bool,
    ) -> R {
        let Some(t) = number else {
            return self.write_json_array_as_list(c, array);
        };
        c.w("from_json(");
        array(c)?;
        c.w(match t {
            "double" => ", 'ARRAY<DOUBLE>')",
            "uint" => ", 'ARRAY<DECIMAL(20, 0)>')",
            _ => ", 'ARRAY<BIGINT>')",
        });
        Ok(())
    }

    fn write_json_array_as_list(&self, c: &mut Converter, array: F) -> R {
        // An object element comes out of ARRAY<STRING> as its JSON text,
        // which get_json_object reads.
        c.w("from_json(");
        array(c)?;
        c.w(", 'ARRAY<STRING>')");
        Ok(())
    }

    fn write_array_subquery_open(&self, c: &mut Converter) {
        c.w("(SELECT collect_list(");
    }

    fn write_array_subquery_expr_close(&self, c: &mut Converter) {
        c.w(")");
    }

    fn convert_regex(&self, re2: &str) -> Result<(String, bool), Error> {
        convert_re2_to_spark(re2)
    }

    fn write_struct_open(&self, c: &mut Converter) {
        c.w("struct(");
    }

    /// None: Spark documents no identifier limit (SPEC.md, "Limits").
    fn max_identifier_length(&self) -> usize {
        0
    }

    /// None: Spark 3.5.3 and 4.3.0 took lambda names of 1,000 characters.
    fn max_alias_length(&self) -> usize {
        0
    }

    /// Spark: none (3.5.3 and 4.3.0 took a 1,000-character column).
    fn max_column_name_length(&self) -> usize {
        0
    }

    fn reserved_words(&self) -> (&'static [&'static str], &'static str) {
        (RESERVED, "Spark SQL")
    }

    fn validate_field_name(&self, name: &str) -> R {
        util::validate_sql_field_name(name, RESERVED, "Spark SQL", self.max_column_name_length())
    }

    fn supports_native_arrays(&self) -> bool {
        true
    }

    fn supports_jsonb(&self) -> bool {
        false
    }
}

/// The JSON-null test of the value at `path` in `base` (Spark 4.0 or later).
/// `is_variant_null()` is true for a JSON null and false for a missing key,
/// which beside a constant takes the `ELSE`; beside another value that can be
/// null the test must be NULL for a missing key, and is `schema_of_variant()
/// = 'VOID'` (SPEC.md, "Missing keys and JSON null", "Two values that can be
/// null").
fn write_variant_null_test(c: &mut Converter, base: F, keys: &[Step]) -> R {
    let two_values = c.two_values_null_test();
    c.w(if two_values {
        "schema_of_variant("
    } else {
        "is_variant_null("
    });
    // A read through an index that reads nothing is NULL.
    if crate::path::reads_nothing(keys) {
        c.w("NULL)");
    } else {
        c.w("variant_get(parse_json(");
        base(c)?;
        c.w("), ");
        write_path_string(c, keys)?;
        c.w("))");
    }
    if two_values {
        c.w(" = 'VOID'");
    }
    Ok(())
}

/// The path string of `keys`, each `'` doubled; around a computed index,
/// `concat('$.rows[', K, '].a')`.
fn write_path_string(c: &mut Converter, keys: &[Step]) -> R {
    crate::path::write_quoted_path(c, keys, crate::path::Concat::Function("concat"))
}

/// `get_json_object(x, '$.a.b')`.
fn write_get_json_object(c: &mut Converter, base: F, keys: &[Step]) -> R {
    c.w("get_json_object(");
    base(c)?;
    c.w(", ");
    write_path_string(c, keys)?;
    c.w(")");
    Ok(())
}

/// ``from_json(x, 'STRUCT<`a`: STRUCT<`b`: T>>').`a`.`b` ``: the value at
/// the keys `keys` of `base` parsed as `leaf`, each key in backquotes;
/// `from_json(x, 'T')` for no key. Where the outermost field is
/// `_corrupt_record`, which `from_json` takes for the column of corrupt
/// records and refuses unless it is a nullable string, the call names that
/// column `-` (SPEC.md, "has() on BigQuery and Spark", "`_corrupt_record`").
pub(crate) fn write_from_json_field(c: &mut Converter, base: F, keys: &[&str], leaf: &str) -> R {
    let mut schema = leaf.to_string();
    for key in keys.iter().rev() {
        schema = format!("STRUCT<`{key}`: {schema}>");
    }
    c.w("from_json(");
    base(c)?;
    c.w(&format!(", '{}'", schema.replace('\'', "''")));
    if keys.first() == Some(&"_corrupt_record") {
        c.w(", map('columnNameOfCorruptRecord', '-')");
    }
    c.w(")");
    for key in keys {
        c.w(&format!(".`{key}`"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::convert_re2_to_spark;

    #[test]
    fn patterns_pass_through_and_risky_ones_are_refused() {
        assert_eq!(
            convert_re2_to_spark("(?i)^a+$").unwrap(),
            ("(?i)^a+$".to_string(), false)
        );
        for bad in ["(a+)+", "a**", "(a|b)*", "(?m)x", "(?=a)", "(a", "a\\"] {
            assert!(convert_re2_to_spark(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_question_mark_of_a_group_opening_is_not_a_quantifier() {
        // `(?:ab)+` holds no quantifier; it was refused as nested.
        for good in ["(?:ab)+", "x(?:ab)*y", "(?i)(?:ab)+", "(?:a)(?:b)?"] {
            assert_eq!(
                convert_re2_to_spark(good).unwrap(),
                (good.to_string(), false),
                "{good}"
            );
        }
        // A quantifier inside the group is still seen, and so is `\(?`.
        for bad in ["(?:a+)+", "(?:a?)*", "(?:\\(?)+"] {
            assert!(convert_re2_to_spark(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_bracket_expression_is_one_character() {
        for bad in [
            r"([)*a]+)+b",
            r"([]a)]+)+b",
            r"(a|[)a])*b",
            r"(a+a)+b",
            "([a",
            "a)",
        ] {
            assert!(convert_re2_to_spark(bad).is_err(), "{bad}");
        }
        for good in [r"([+])+", r"\++", r"[(?=]x", r"[]a)]x", r"(\p{L})+"] {
            assert_eq!(
                convert_re2_to_spark(good).unwrap(),
                (good.to_string(), false),
                "{good}"
            );
        }
    }
}
