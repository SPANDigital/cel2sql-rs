//! Method and function calls: strings, `size()`, `has()`, casts and regular
//! expressions.

use cel::IdedExpr;

use super::Converter;

use super::timestamps::accessor_part;
use crate::ast;
use crate::dialect::{F, R};
use crate::error::Error;
use crate::path::Step;
use crate::util;

const TIMESTAMP_FIELD_NAMES: &[&str] = &["created_at", "updated_at", "timestamp", "ts"];

fn args_error(name: &str, want: &str) -> Error {
    Error::InvalidArguments(format!("{name}() requires {want}"))
}

impl Converter {
    /// `target.name(args)`.
    pub(super) fn method_call(
        &mut self,
        e: &IdedExpr,
        name: &str,
        obj: &IdedExpr,
        args: &[IdedExpr],
    ) -> R {
        let d = self.d;
        match name {
            "contains" => self.visit_contains(obj, args, false),
            "startsWith" | "endsWith" => {
                let whole = self.whole.contains(&e.id);
                self.visit_like_affix(obj, args, name, name == "startsWith", whole, false)
            }
            "matches" => match args {
                [pattern] => self.visit_matches(obj, pattern, false),
                _ => Err(args_error("matches", "exactly 1 argument")),
            },
            "size" => self.visit_size(obj),
            "lowerAscii" | "upperAscii" | "trim" => {
                self.w(match name {
                    "lowerAscii" => "LOWER(",
                    "upperAscii" => "UPPER(",
                    _ => "TRIM(",
                });
                self.visit(obj)?;
                self.w(")");
                Ok(())
            }
            "charAt" => self.visit_char_at(obj, args),
            "indexOf" => self.visit_index_of(obj, args),
            "lastIndexOf" => self.visit_last_index_of(obj, args),
            "substring" => self.visit_substring(obj, args),
            "replace" => self.visit_replace(obj, args),
            "reverse" => d.write_reverse(self, &mut |c: &mut Converter| c.visit(obj)),
            "split" => self.visit_split(obj, args),
            "join" => self.visit_join(obj, args),
            "format" => self.visit_format(obj, args),
            _ if accessor_part(name).is_some() => {
                self.visit_timestamp_extract(obj, name, args, false)
            }
            _ => Err(Error::UnsupportedExpression(format!(
                "unsupported method {name}()"
            ))),
        }
    }

    /// `name(args)`, a global function.
    pub(super) fn function_call(&mut self, name: &str, args: &[IdedExpr]) -> R {
        match (name, args) {
            ("size", [x]) => self.visit_size(x),
            ("size", _) => Err(args_error("size", "exactly 1 argument")),
            ("matches", [target, pattern]) => self.visit_matches(target, pattern, false),
            ("bool" | "bytes" | "double" | "int" | "uint" | "string", _) => {
                self.visit_type_cast(name, args)
            }
            ("timestamp", _) => self.visit_timestamp_func(args),
            ("duration", _) => self.visit_duration_func(args),
            ("interval", _) => self.visit_interval_func(args),
            ("date" | "time" | "datetime", _) => self.visit_datetime_constructor(name, args),
            _ => {
                // current_date(), current_datetime() and anything else: the
                // name in upper case, with the arguments.
                self.w(&name.to_ascii_uppercase());
                self.w("(");
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        self.w(", ");
                    }
                    self.visit(arg)?;
                }
                self.w(")");
                Ok(())
            }
        }
    }

    /// `obj.contains(needle)`; its negation with `negated` (only where the
    /// dialect pushes negation down).
    pub(super) fn visit_contains(&mut self, obj: &IdedExpr, args: &[IdedExpr], negated: bool) -> R {
        let [needle] = args else {
            return Err(args_error("contains", "exactly 1 argument"));
        };
        if let Some(s) = ast::string_literal(needle) {
            util::validate_no_null_bytes(s, "string literals")?;
        }
        let d = self.d;
        let mut write_haystack = |c: &mut Converter| c.visit_operand_of_infix(obj);
        let mut write_needle = |c: &mut Converter| c.visit(needle);
        if negated {
            return d.write_negated_contains(self, &mut write_haystack, &mut write_needle);
        }
        d.write_contains(self, &mut write_haystack, &mut write_needle)
    }

    /// The left operand of an infix form such as `LIKE` or `~`, in
    /// parentheses when it is an operator.
    fn visit_operand_of_infix(&mut self, e: &IdedExpr) -> R {
        if ast::is_binary_or_ternary(e) {
            self.w("(");
            self.visit(e)?;
            self.w(")");
            return Ok(());
        }
        self.visit(e)
    }

    /// `startsWith` (`prefix`) or `endsWith` as `LIKE`. A literal argument is
    /// escaped here and written as one pattern; any other is escaped in SQL
    /// with nested `REPLACE` calls. `negated` (only where the dialect pushes
    /// negation down) writes the dialect's negated form.
    pub(super) fn visit_like_affix(
        &mut self,
        obj: &IdedExpr,
        args: &[IdedExpr],
        name: &str,
        prefix: bool,
        whole: bool,
        negated: bool,
    ) -> R {
        let [arg] = args else {
            return Err(args_error(name, "exactly 1 argument"));
        };
        if ast::literal(arg).is_some() && ast::string_literal(arg).is_none() {
            return Err(args_error(name, "a string argument"));
        }
        let raw = ast::string_literal(arg);
        if let Some(raw) = raw {
            util::validate_no_null_bytes(raw, "LIKE patterns")?;
        }
        let d = self.d;
        if !d.affix_match_uses_like() {
            let mut write_affix = |c: &mut Converter| match raw {
                Some(raw) => {
                    d.write_string_literal(c, raw);
                    Ok(())
                }
                None => c.visit(arg),
            };
            let mut write_str = |c: &mut Converter| c.visit(obj);
            return if prefix {
                d.write_starts_with(self, &mut write_str, &mut write_affix, negated)
            } else {
                d.write_ends_with(self, &mut write_str, &mut write_affix, negated)
            };
        }
        if negated {
            return Err(Error::UnsupportedDialectFeature(format!(
                "a negated {name}() is not supported by {}",
                d.display_name()
            )));
        }
        // The string is the left operand of LIKE, as of a comparison.
        self.write_json_safe_operand(
            obj,
            &mut |c: &mut Converter| c.visit_operand_of_infix(obj),
            whole,
        )?;
        self.w(" LIKE ");
        match raw {
            Some(raw) => {
                let pattern = util::escape_like_pattern(raw);
                let pattern = if prefix {
                    format!("{pattern}%")
                } else {
                    format!("%{pattern}")
                };
                d.write_string_literal(self, &pattern);
            }
            None => {
                let mut write_escaped = |c: &mut Converter| {
                    c.w("REPLACE(REPLACE(REPLACE(");
                    c.visit(arg)?;
                    for (old, new) in [("\\", "\\\\"), ("%", "\\%"), ("_", "\\_")] {
                        c.w(", ");
                        d.write_string_literal(c, old);
                        c.w(", ");
                        d.write_string_literal(c, new);
                        c.w(")");
                    }
                    Ok(())
                };
                let mut write_wildcard = |c: &mut Converter| {
                    d.write_string_literal(c, "%");
                    Ok(())
                };
                if prefix {
                    d.write_like_pattern_concat(self, &mut write_escaped, &mut write_wildcard)?;
                } else {
                    d.write_like_pattern_concat(self, &mut write_wildcard, &mut write_escaped)?;
                }
            }
        }
        d.write_like_escape(self);
        Ok(())
    }

    /// `target.matches(pattern)` and `matches(target, pattern)`. A literal
    /// pattern is translated from RE2 and checked; any other is passed to the
    /// engine unchanged. `negated` writes the dialect's negated form.
    pub(super) fn visit_matches(
        &mut self,
        target: &IdedExpr,
        pattern: &IdedExpr,
        negated: bool,
    ) -> R {
        let d = self.d;
        let mut write_target = |c: &mut Converter| c.visit_operand_of_infix(target);
        if ast::literal(pattern).is_none() {
            let column = self.is_column_reference(pattern);
            let mut write_pattern = |c: &mut Converter| {
                // Anything but a column is parenthesized: `name ~ '^' || p`
                // reads as `(name ~ '^') || p`.
                if column {
                    return c.visit(pattern);
                }
                c.w("(");
                c.visit(pattern)?;
                c.w(")");
                Ok(())
            };
            if negated {
                return d.write_negated_regex_match_expr(
                    self,
                    &mut write_target,
                    &mut write_pattern,
                );
            }
            return d.write_regex_match_expr(self, &mut write_target, &mut write_pattern);
        }
        let Some(raw) = ast::string_literal(pattern) else {
            return Err(args_error("matches", "a string pattern"));
        };
        let (converted, case_insensitive) = d.convert_regex(raw)?;
        if negated {
            return d.write_negated_regex_match(
                self,
                &mut write_target,
                &converted,
                case_insensitive,
            );
        }
        d.write_regex_match(self, &mut write_target, &converted, case_insensitive)
    }

    /// `size(x)` and `x.size()`.
    fn visit_size(&mut self, x: &IdedExpr) -> R {
        self.write_size(x, false)
    }

    /// `size(x)`. With `list`, `x` is known to be a list (a branch of a
    /// conditional list) and anything not recognised otherwise is measured as
    /// a list column, not as a string.
    fn write_size(&mut self, x: &IdedExpr, list: bool) -> R {
        let d = self.d;
        let x = self.skip_empty_concat_checked(x)?;
        if ast::is_empty_list(x) {
            self.check_folded_names(x)?;
            // An empty list has no element type to write (PostgreSQL's
            // ARRAY[] does not parse): its length is 0, on every dialect
            // (SPEC.md, "NULL list columns").
            self.w("0");
            return Ok(());
        }
        if let Some(src) = self.json_array_source(x, true) {
            let is_jsonb = src.is_jsonb;
            return d.write_json_array_length(
                self,
                &mut |c: &mut Converter| c.write_json_array(&src, true),
                is_jsonb,
            );
        }
        let mut write_x = |c: &mut Converter| c.visit(x);
        if matches!(ast::method(x), Some(("split", _, _))) {
            return d.write_split_length(self, &mut write_x);
        }
        if self.is_list_of_lists_column(x) {
            // The number of inner lists (SPEC.md, "Lists of lists").
            self.check_list_of_lists(x)?;
            return d.write_list_of_lists_length(self, &mut write_x);
        }
        if self.is_native_list_column(x) || self.is_lambda_comprehension_result(x) {
            // NULL for a NULL list (SPEC.md, "NULL list columns"); so is
            // transform() or filter() of one.
            return d.write_list_column_length(self, &mut write_x);
        }
        if let Some((ast::op::CONDITIONAL, None, [cond, a, b])) = ast::call(x) {
            if self.is_array_expression(x) {
                return self.write_conditional_list_size(cond, a, b);
            }
        }
        if ast::binary(x, ast::op::ADD).is_some() && self.is_array_expression(x) {
            // The length of a concatenation, with no COALESCE: NULL where a
            // list is NULL, as CEL fails there; of the first dimension only
            // where it may hold lists.
            if holds_list_literal(x) {
                return d.write_nested_list_length(self, &mut write_x);
            }
            return d.write_list_column_length(self, &mut write_x);
        }
        if self.is_array_expression(x) {
            return self.write_array_length_guarded(x);
        }
        if list {
            return d.write_list_column_length(self, &mut write_x);
        }
        self.write_length(x)
    }

    /// `size(c ? a : b)` of lists: `CASE c WHEN TRUE THEN size(a) WHEN FALSE
    /// THEN size(b) END`, each branch measured as itself. NULL where `c` is, or
    /// where the selected branch is a NULL list, as CEL fails there; 0 for an
    /// empty list, including an empty map()/filter() (a NULL subquery result
    /// on MySQL); the first dimension only of a nested list.
    /// The conditional counts one level toward the depth limit, as visiting
    /// it would.
    fn write_conditional_list_size(&mut self, cond: &IdedExpr, a: &IdedExpr, b: &IdedExpr) -> R {
        self.deeper(|c| c.write_conditional_list_size_inner(cond, a, b))
    }

    fn write_conditional_list_size_inner(
        &mut self,
        cond: &IdedExpr,
        a: &IdedExpr,
        b: &IdedExpr,
    ) -> R {
        self.value_depth += 1;
        self.case_conditions.insert(cond.id);
        let result = (|| {
            self.w("CASE ");
            self.visit_predicate(cond)?;
            self.w(" WHEN TRUE THEN ");
            self.write_size(a, true)?;
            self.w(" WHEN FALSE THEN ");
            self.write_size(b, true)?;
            self.w(" END");
            Ok(())
        })();
        self.value_depth -= 1;
        result
    }

    /// The length of a list. Of `map()` or `filter()` (a subquery) over a
    /// list that may be NULL it is `CASE WHEN T(L) THEN <length> END`: the
    /// subquery over a NULL list is an empty list, where CEL fails (SPEC.md,
    /// "NULL list columns", "NULL lists in a concatenation"). A chain,
    /// `L.filter(...).map(...)`, is guarded on the list it starts from, and
    /// a conditional or a concatenation by its NULL test.
    fn write_array_length_guarded(&mut self, x: &IdedExpr) -> R {
        let d = self.d;
        if ast::comprehension(x).is_none_or(|c| !c.kind.gives_list()) {
            return d.write_array_length(self, 1, &mut |c: &mut Converter| c.visit(x));
        }
        self.write_list_null_guarded(x, &mut |c: &mut Converter| {
            d.write_array_length(c, 1, &mut |c: &mut Converter| c.visit(x))
        })
    }

    /// The length of a string in characters, or of bytes in bytes.
    fn write_length(&mut self, x: &IdedExpr) -> R {
        let d = self.d;
        let mut write_x = |c: &mut Converter| c.visit(x);
        if self.is_bytes_expression(x) {
            return d.write_bytes_length(self, &mut write_x);
        }
        d.write_string_length(self, &mut write_x)
    }

    /// A non-literal int argument of `SUBSTRING`.
    fn write_substring_int(&mut self, x: &IdedExpr, grouped: bool) -> R {
        let d = self.d;
        d.write_substring_int(self, &mut |c: &mut Converter| c.visit(x), grouped)
    }

    fn visit_char_at(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let [index] = args else {
            return Err(args_error("charAt", "exactly 1 argument"));
        };
        self.w("SUBSTRING(");
        self.visit(obj)?;
        self.w(", ");
        match ast::int_literal(index) {
            Some(i) => self.w(&(i + 1).to_string()),
            None => {
                self.write_substring_int(index, false)?;
                self.w(" + 1");
            }
        }
        self.w(", 1)");
        Ok(())
    }

    /// `indexOf(sub)` and `indexOf(sub, offset)` (SPEC.md, "indexOf with an
    /// offset").
    fn visit_index_of(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let d = self.d;
        let (needle, offset_arg) = match args {
            [n] => (n, None),
            [n, o] => (n, Some(o)),
            _ => return Err(args_error("indexOf", "1 or 2 arguments")),
        };
        let mut write_needle = |c: &mut Converter| c.visit(needle);
        let Some(offset_arg) = offset_arg else {
            let mut write_str = |c: &mut Converter| c.visit(obj);
            self.w("CASE WHEN ");
            d.write_string_position(self, &mut write_needle, &mut write_str)?;
            self.w(" > 0 THEN ");
            d.write_string_position(self, &mut write_needle, &mut write_str)?;
            self.w(" - 1 ELSE -1 END");
            return Ok(());
        };
        let offset = ast::int_literal(offset_arg);
        if let Some(o) = offset {
            if o < 0 {
                return Err(Error::InvalidArguments(format!(
                    "indexOf() offset {o} is negative"
                )));
            }
        }
        let mut write_tail = |c: &mut Converter| {
            c.w("SUBSTRING(");
            c.visit(obj)?;
            c.w(", ");
            match offset {
                Some(o) => c.w(&format!("{})", o + 1)),
                None => {
                    c.write_substring_int(offset_arg, false)?;
                    c.w(" + 1)");
                }
            }
            Ok(())
        };
        self.w("CASE WHEN ");
        d.write_string_position(self, &mut write_needle, &mut write_tail)?;
        self.w(" > 0 THEN ");
        d.write_string_position(self, &mut write_needle, &mut write_tail)?;
        match offset {
            Some(o) => self.w(&format!(" + {o} - 1 ELSE -1 END")),
            None => {
                self.w(" + ");
                if d.casts_index_of_offset_sum() {
                    self.write_substring_int(offset_arg, false)?;
                } else {
                    self.visit(offset_arg)?;
                }
                self.w(" - 1 ELSE -1 END");
            }
        }
        Ok(())
    }

    /// `lastIndexOf(sub)` and `lastIndexOf(sub, offset)` (SPEC.md,
    /// "lastIndexOf with an offset"): the last match found by reversing the
    /// string and the substring.
    fn visit_last_index_of(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let d = self.d;
        let (sub, offset_arg) = match args {
            [s] => (s, None),
            [s, o] => (s, Some(o)),
            _ => return Err(args_error("lastIndexOf", "1 or 2 arguments")),
        };
        let offset = offset_arg.and_then(ast::int_literal);
        if let Some(o) = offset {
            if o < 0 {
                return Err(Error::InvalidArguments(format!(
                    "lastIndexOf() offset {o} is negative"
                )));
            }
        }
        let mut write_sub = |c: &mut Converter| c.visit(sub);
        // The string, or with an offset the prefix that ends where a match
        // starting at the offset would end.
        let mut write_str = |c: &mut Converter| {
            let Some(offset_arg) = offset_arg else {
                return c.visit(obj);
            };
            c.w("SUBSTRING(");
            c.visit(obj)?;
            c.w(", 1, ");
            match offset {
                Some(o) => c.w(&o.to_string()),
                None => c.write_substring_int(offset_arg, false)?,
            }
            c.w(" + ");
            d.write_string_length(c, &mut |c: &mut Converter| c.visit(sub))?;
            c.w(")");
            Ok(())
        };
        self.w("CASE WHEN ");
        if let Some(offset_arg) = offset_arg {
            self.write_length(obj)?;
            self.w(" > ");
            match offset {
                Some(o) => self.w(&o.to_string()),
                None => self.visit(offset_arg)?,
            }
            self.w(" AND ");
        }
        let mut position = |c: &mut Converter, write_str: &mut dyn FnMut(&mut Converter) -> R| {
            d.write_string_position(
                c,
                &mut |c: &mut Converter| d.write_reverse(c, &mut write_sub),
                &mut |c: &mut Converter| d.write_reverse(c, &mut *write_str),
            )
        };
        position(self, &mut write_str)?;
        self.w(" > 0 THEN ");
        if offset_arg.is_none() {
            self.write_length(obj)?;
        } else {
            d.write_string_length(self, &mut write_str)?;
        }
        self.w(" - ");
        position(self, &mut write_str)?;
        self.w(" - ");
        self.write_length(sub)?;
        self.w(" + 1 ELSE -1 END");
        Ok(())
    }

    /// `substring(start[, end])` is `SUBSTRING(s, start + 1[, end - start])`
    /// (SPEC.md, "SUBSTRING arguments").
    fn visit_substring(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let (start_arg, end_arg) = match args {
            [s] => (s, None),
            [s, e] => (s, Some(e)),
            _ => return Err(args_error("substring", "1 or 2 arguments")),
        };
        let start = ast::int_literal(start_arg);
        let end = end_arg.and_then(ast::int_literal);
        self.w("SUBSTRING(");
        self.visit(obj)?;
        self.w(", ");
        match start {
            Some(s) => self.w(&(s + 1).to_string()),
            None => {
                self.write_substring_int(start_arg, false)?;
                self.w(" + 1");
            }
        }
        if let Some(end_arg) = end_arg {
            self.w(", ");
            match (start, end) {
                (Some(s), Some(e)) => self.w(&(e - s).to_string()),
                _ => {
                    match end {
                        Some(e) => self.w(&e.to_string()),
                        None => self.write_substring_int(end_arg, false)?,
                    }
                    self.w(" - ");
                    match start {
                        Some(s) => self.w(&s.to_string()),
                        None => self.write_substring_int(start_arg, true)?,
                    }
                }
            }
        }
        self.w(")");
        Ok(())
    }

    fn visit_replace(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let (old, new) = match args {
            [o, n] | [o, n, _] => (o, n),
            _ => return Err(args_error("replace", "2 or 3 arguments")),
        };
        if let [_, _, limit] = args {
            if let Some(l) = ast::int_literal(limit) {
                if l != -1 {
                    return Err(Error::UnsupportedExpression(format!(
                        "replace() with limit {l} is not supported"
                    )));
                }
            }
        }
        self.w("REPLACE(");
        self.visit(obj)?;
        self.w(", ");
        self.visit(old)?;
        self.w(", ");
        self.visit(new)?;
        self.w(")");
        Ok(())
    }

    /// `split(d)` and `split(d, n)` (SPEC.md, "Splitting a string").
    fn visit_split(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let d = self.d;
        let mut write_str = |c: &mut Converter| c.visit(obj);
        // A dialect whose split takes a regular expression (Spark) gets the
        // literal delimiter with its metacharacters escaped, as CEL's
        // delimiter is a plain string; a delimiter that is not a literal
        // cannot be escaped there.
        let mut write_delim = |c: &mut Converter| {
            if !d.split_delimiter_is_regex() {
                return c.visit(&args[0]);
            }
            match ast::string_literal(&args[0]) {
                Some(text) => c.write_string_value(&util::quote_java_regex(text)),
                None => Err(Error::UnsupportedDialectFeature(format!(
                    "split() with a delimiter that is not a string literal is not supported by {}: its split takes a regular expression",
                    d.display_name()
                ))),
            }
        };
        match args {
            [_] => d.write_split(self, &mut write_str, &mut write_delim),
            [_, limit] => {
                // The limit decides the form: an integer literal, written as
                // a number.
                let limit = match ast::literal(limit) {
                    None => {
                        return Err(Error::UnsupportedExpression(
                            "split() with a limit that is not a literal is not supported".into(),
                        ));
                    }
                    Some(_) => ast::int_literal(limit)
                        .ok_or_else(|| args_error("split", "an integer literal limit"))?,
                };
                if limit < 0 {
                    d.write_split(self, &mut write_str, &mut write_delim)
                } else if limit < 2 {
                    d.write_split_short(self, &mut write_str, limit)
                } else {
                    d.write_split_with_limit(self, &mut write_str, &mut write_delim, limit)
                }
            }
            _ => Err(args_error("split", "1 or 2 arguments")),
        }
    }

    fn visit_join(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let d = self.d;
        let mut write_array = |c: &mut Converter| c.visit(obj);
        match args {
            [] => d.write_join(self, &mut write_array, &mut |c: &mut Converter| {
                d.write_string_literal(c, "");
                Ok(())
            }),
            [delim] => d.write_join(self, &mut write_array, &mut |c: &mut Converter| {
                c.visit(delim)
            }),
            _ => Err(args_error("join", "0 or 1 arguments")),
        }
    }

    /// `"fmt".format([args])`: the specifiers `%s %d %f %o %e %E %g %G`, each
    /// written as `%s`.
    fn visit_format(&mut self, obj: &IdedExpr, args: &[IdedExpr]) -> R {
        let [list] = args else {
            return Err(args_error(
                "format",
                "exactly 1 argument (the argument list)",
            ));
        };
        let fmt = ast::string_literal(obj)
            .ok_or_else(|| args_error("format", "a string literal format"))?;
        let mut sql_fmt = String::new();
        let mut chars = fmt.chars().peekable();
        while let Some(ch) = chars.next() {
            sql_fmt.push(ch);
            if ch != '%' {
                continue;
            }
            match chars.peek().copied() {
                Some(spec) if spec.is_ascii_alphabetic() => {
                    if !"sdfoeEgG".contains(spec) {
                        return Err(Error::UnsupportedExpression(format!(
                            "unsupported format specifier %{spec}"
                        )));
                    }
                    chars.next();
                    sql_fmt.push('s');
                }
                _ => {}
            }
        }
        let elements: &[IdedExpr] = ast::list(list).unwrap_or(&[]);
        let d = self.d;
        d.write_format(
            self,
            &sql_fmt,
            elements.len(),
            &mut |c: &mut Converter, i| c.visit(&elements[i]),
        )
    }

    /// `has(operand.field)`: `IS NOT NULL`, or a test of a JSON key.
    pub(super) fn visit_has(&mut self, e: &IdedExpr, operand: &IdedExpr, field: &str) -> R {
        let table = self.root_ident(operand);
        // has(x[i].f) over a list held in JSON, where the dialect has no
        // exact form for it.
        if !self.d.json_has_off_list_element()
            && matches!(ast::binary(operand, ast::op::INDEX),
                Some((_, i)) if ast::string_literal(i).is_none()
                    && !matches!(super::json::literal_index_step(i), Some(crate::path::Step::Nothing)))
            && (self.is_json_variable_root(table) || self.json_list_index_source(operand).is_some())
        {
            return Err(Error::UnsupportedDialectFeature(format!(
                "has() of a JSON key read directly off a list element is not supported by {}",
                self.d.display_name()
            )));
        }
        // Two or more steps of a JSON variable, a key read off a list element
        // included (`has(tree.rows[0].b)`): the path itself is tested, as a
        // key whose value is JSON null is present (SPEC.md, "JSON key
        // chains", "has() of a key of an element").
        let (root_node, parts) = self.collect_json_chain(e);
        let root = ast::ident(root_node);
        if self.is_json_variable_root(root) && parts.len() >= 2 {
            let is_jsonb = self.json_root_is_jsonb(root);
            return self.write_json_has(
                e,
                is_jsonb,
                &mut |c: &mut Converter| c.visit(root_node),
                &parts,
                root,
            );
        }
        // One key of a JSON variable.
        if self.is_json_variable_root(table) && ast::select(operand).is_none() {
            let is_jsonb = self.json_root_is_jsonb(table);
            return self.write_json_has(
                e,
                is_jsonb,
                &mut |c: &mut Converter| c.visit(operand),
                &[Step::Key(field.to_string())],
                ast::ident(operand),
            );
        }
        // A key of a JSON column: has(t.json.k).
        if let Some((parent_obj, parent_field)) = ast::select(operand) {
            if let Some(parent_table) = self.root_ident(parent_obj) {
                if self.is_field_json(parent_table, parent_field) {
                    let is_jsonb = self.is_field_jsonb(parent_table, parent_field);
                    return self.write_json_has(
                        e,
                        is_jsonb,
                        &mut |c: &mut Converter| c.visit(operand),
                        &[Step::Key(field.to_string())],
                        None,
                    );
                }
            }
        }
        if let Some(table) = table {
            if self.is_nested_json_field(operand, field) {
                if parts.len() >= 3 {
                    let column = parts[0].name().to_string();
                    // Written bare: a column name, not a key.
                    self.d.validate_column_name(&column)?;
                    let is_jsonb = self.is_field_jsonb(table, &column);
                    return self.write_json_has(
                        e,
                        is_jsonb,
                        &mut |c: &mut Converter| {
                            c.visit(root_node)?;
                            c.w(".");
                            c.w(&column);
                            Ok(())
                        },
                        &parts[1..],
                        None,
                    );
                }
                self.build_json_path(e)?;
                self.w(" IS NOT NULL");
                return Ok(());
            }
        }
        self.member_dot(e, operand, field)?;
        self.w(" IS NOT NULL");
        Ok(())
    }

    /// `has()` of the JSON path `keys` (one or more) in `base`. Away from
    /// the top it is NULL wherever CEL fails, where the parent is not an
    /// object: `CASE WHEN <parent is an object> THEN <form> END` (SPEC.md,
    /// "JSON key chains", "`has()` where CEL fails"). At the top a FALSE
    /// selects no row as a NULL does, and the form stands alone.
    ///
    /// `root` names the value the path starts from: where it is the
    /// element of a comprehension over a JSON list, a dialect that reads
    /// such an element as text tests its type first (SQLite's `json_each`
    /// gives a string holding JSON text bare), or refuses (Spark) (SPEC.md,
    /// "JSON key chains", "has() on a loop element").
    fn write_json_has(
        &mut self,
        e: &IdedExpr,
        is_jsonb: bool,
        base: F,
        keys: &[Step],
        root: Option<&str>,
    ) -> R {
        let d = self.d;
        // Each step is checked before anything is written, and counts toward
        // the depth limit, as under the other emitters.
        self.check_chain_steps(keys.len())?;
        self.validate_steps(keys)?;
        let element = root.filter(|r| self.json_element_vars.contains_key(*r));
        if element.is_some() && !d.json_has_on_loop_element() {
            return Err(Error::UnsupportedDialectFeature(format!(
                "has() of a key of an element of a JSON list is not supported by {}",
                d.display_name()
            )));
        }
        let start = self.len();
        // A read through an index that reads nothing: NULL, as CEL fails;
        // away from the top the guard is kept around the NULL read (SPEC.md,
        // "JSON key chains", "List indexes that read nothing").
        if crate::path::reads_nothing(keys) {
            if self.is_top(e) {
                self.w("NULL");
                return Ok(());
            }
            self.w("CASE WHEN ");
            d.write_json_nothing_object_test(self, is_jsonb)?;
            self.w(" THEN NULL IS NOT NULL END");
            if self.not_operands.contains(&e.id) {
                let form = self.take_from(start);
                self.w("(");
                self.w(&form);
                self.w(")");
            }
            return Ok(());
        }
        let guarded = !self.is_top(e) && d.json_has_needs_object_guard();
        let element_test = match element {
            Some(var) => {
                let test_start = self.len();
                if d.write_json_element_object_test(self, var)? {
                    Some(self.take_from(test_start))
                } else {
                    None
                }
            }
            None => None,
        };
        if let Some(test) = element_test {
            self.w("CASE WHEN ");
            self.w(&test);
            if guarded && keys.len() > 1 {
                self.w(" AND ");
                d.write_json_object_test(self, &mut *base, &keys[..keys.len() - 1], is_jsonb)?;
            }
            self.w(" THEN ");
            match keys {
                [Step::Key(key)] => d.write_json_existence(self, is_jsonb, key, base)?,
                _ => d.write_json_path_existence(self, is_jsonb, base, keys)?,
            }
            self.w(" END");
        } else if guarded {
            d.write_json_has_guard(self, is_jsonb, base, keys)?;
        } else {
            match keys {
                [Step::Key(key)] => d.write_json_existence(self, is_jsonb, key, base)?,
                _ => d.write_json_path_existence(self, is_jsonb, base, keys)?,
            }
        }
        // A `CASE` under `NOT` is parenthesized: NOT (CASE ... END).
        if self.not_operands.contains(&e.id) && self.out[start..].starts_with("CASE ") {
            let form = self.take_from(start);
            self.w("(");
            self.w(&form);
            self.w(")");
        }
        Ok(())
    }

    /// `bool(x)`, `int(x)`, `string(x)` and the other conversions.
    fn visit_type_cast(&mut self, type_name: &str, args: &[IdedExpr]) -> R {
        let d = self.d;
        let [x] = args else {
            return Err(args_error(type_name, "exactly 1 argument"));
        };
        // int(timestamp) is its Unix time.
        if type_name == "int"
            && self
                .root_ident(x)
                .is_some_and(|r| TIMESTAMP_FIELD_NAMES.contains(&r))
        {
            return d.write_epoch_extract(self, &mut |c: &mut Converter| c.visit(x));
        }
        if matches!(type_name, "int" | "uint" | "string") && self.is_bool_expression(x) {
            let mut write_x = |c: &mut Converter| c.visit(x);
            if type_name == "string" {
                let atomic = ast::ident(x).is_some()
                    || ast::select(x).is_some()
                    || ast::literal(x).is_some();
                let nullable = ast::literal(x).is_none();
                return d.write_bool_to_string_cast(
                    self,
                    &mut write_x,
                    &mut |c: &mut Converter| {
                        c.w(if atomic { "NOT " } else { "NOT (" });
                        c.visit(x)?;
                        if !atomic {
                            c.w(")");
                        }
                        Ok(())
                    },
                    nullable,
                );
            }
            return d.write_bool_to_int_cast(self, type_name, &mut write_x);
        }
        self.w("CAST(");
        self.visit(x)?;
        self.w(" AS ");
        let t = d.type_name(type_name);
        self.w(&t);
        self.w(")");
        Ok(())
    }
}

/// Whether the concatenation `e` holds a list literal one of whose elements
/// is a list, through `+` and conditionals.
fn holds_list_literal(e: &IdedExpr) -> bool {
    if let Some(items) = ast::list(e) {
        return items.iter().any(|x| ast::list(x).is_some());
    }
    if let Some((l, r)) = ast::binary(e, ast::op::ADD) {
        return holds_list_literal(l) || holds_list_literal(r);
    }
    if let Some((ast::op::CONDITIONAL, None, [_, a, b])) = ast::call(e) {
        return holds_list_literal(a) || holds_list_literal(b);
    }
    false
}
