//! Timestamps, durations, and the SQL date and time values of the
//! `sql-datetime` environment.

use cel::IdedExpr;
use cel::common::ast::Expr;

use super::Converter;
use crate::ast::{self, op};
use crate::dialect::{DateKind, F, R};
use crate::error::Error;
use crate::util;

/// The field a timestamp accessor reads.
pub(super) fn accessor_part(method: &str) -> Option<&'static str> {
    Some(match method {
        "getFullYear" => "YEAR",
        "getMonth" => "MONTH",
        "getDate" | "getDayOfMonth" => "DAY",
        "getHours" => "HOUR",
        "getMinutes" => "MINUTE",
        "getSeconds" => "SECOND",
        "getMilliseconds" => "MILLISECONDS",
        "getDayOfYear" => "DOY",
        "getDayOfWeek" => "DOW",
        _ => return None,
    })
}

/// Accessors whose SQL counts from 1 where CEL counts from 0.
fn is_zero_based(method: &str) -> bool {
    matches!(method, "getMonth" | "getDayOfMonth" | "getDayOfYear")
}

/// Functions that give a timestamp, a date, a time or a duration.
pub(super) const TEMPORAL_FUNCTIONS: &[&str] = &[
    "duration",
    "interval",
    "timestamp",
    "date",
    "time",
    "datetime",
    "current_date",
    "current_datetime",
];

/// Columns taken to be timestamps, with no declared type, in a comparison
/// of two timestamps (as in Python's `_is_timestamp_field`).
const TIMESTAMP_NAMES: &[&str] = &["created_at", "updated_at", "timestamp", "ts"];

/// Identifiers taken to be timestamps or dates in arithmetic.
const TEMPORAL_NAMES: &[&str] = &[
    "created_at",
    "updated_at",
    "birthday",
    "fixed_time",
    "scheduled_at",
];

fn is_accessor_call(e: &IdedExpr) -> bool {
    matches!(ast::method(e), Some((m, _, _)) if accessor_part(m).is_some())
}

/// The immediate sub-expressions of `e`.
fn children(e: &IdedExpr) -> Vec<&IdedExpr> {
    match &e.expr {
        Expr::Call(c) => c
            .target
            .as_deref()
            .into_iter()
            .chain(c.args.iter())
            .collect(),
        Expr::Select(s) => vec![&s.operand],
        Expr::List(l) => l.elements.iter().collect(),
        Expr::Comprehension(c) => vec![&c.iter_range, &c.loop_step],
        _ => Vec::new(),
    }
}

impl Converter {
    /// `timestamp(s)` and `timestamp(datetime, zone)`.
    pub(super) fn visit_timestamp_func(&mut self, args: &[IdedExpr]) -> R {
        let d = self.d;
        match args {
            [x] => match ast::string_literal(x) {
                Some(text) => {
                    d.write_timestamp_literal_cast(self, &mut |c: &mut Converter| c.visit(x), text)
                }
                None if self.is_timestamp_expression(x) => {
                    // timestamp(x) of a timestamp is x alone: a cast is not
                    // the identity everywhere (MySQL's DATETIME rounds the
                    // fraction, SQLite's datetime() drops it; SPEC.md,
                    // "Timestamp literals").
                    let parens =
                        ast::binary(x, op::ADD).is_some() || ast::binary(x, op::SUBTRACT).is_some();
                    if parens {
                        self.w("(");
                    }
                    self.visit(x)?;
                    if parens {
                        self.w(")");
                    }
                    Ok(())
                }
                // timestamp(n) of an int is n seconds after the Unix epoch
                // (SPEC.md, "Timestamps from numbers").
                None if self.is_int_expression(x) => d
                    .write_timestamp_from_unix_seconds(self, &mut |c: &mut Converter| {
                        c.visit_json_int_cast(x)
                    }),
                None => d.write_timestamp_cast(self, &mut |c: &mut Converter| c.visit(x)),
            },
            [x, tz] => {
                self.visit(x)?;
                self.w(" AT TIME ZONE ");
                self.visit(tz)
            }
            _ => Err(Error::InvalidArguments(
                "timestamp() requires 1 or 2 arguments".into(),
            )),
        }
    }

    /// `duration("1h30m")`, written as an interval of the largest exact unit.
    pub(super) fn visit_duration_func(&mut self, args: &[IdedExpr]) -> R {
        let [x] = args else {
            return Err(Error::InvalidArguments(
                "duration() requires exactly 1 argument".into(),
            ));
        };
        let Some(text) = ast::string_literal(x) else {
            return Err(Error::InvalidArguments(
                "duration() requires a string literal argument".into(),
            ));
        };
        let (value, unit) = util::parse_duration(text)?;
        let d = self.d;
        let unit_ns: i128 = match unit {
            "NANOSECOND" => 1,
            "MICROSECOND" => 1_000,
            _ => 1_000_000,
        };
        let resolution = d.duration_resolution_ns();
        if unit_ns < resolution {
            // INTERVAL 1 NANOSECOND adds nothing where the engine keeps
            // microseconds, and SQLite computes to the millisecond (SPEC.md,
            // "Durations finer than a dialect keeps").
            return Err(Error::UnsupportedDialectFeature(format!(
                "duration {text:?} is not a whole number of {resolution} nanoseconds, the finest {} keeps",
                d.display_name()
            )));
        }
        d.write_duration(self, value, unit);
        Ok(())
    }

    /// `interval(n, UNIT)` (SPEC.md, "Intervals").
    pub(super) fn visit_interval_func(&mut self, args: &[IdedExpr]) -> R {
        let [value, unit] = args else {
            return Err(Error::InvalidArguments(
                "interval() requires exactly 2 arguments".into(),
            ));
        };
        let unit = ast::ident(unit)
            .ok_or_else(|| Error::InvalidArguments("interval() requires a unit identifier".into()))?
            .to_string();
        let d = self.d;
        if !self.parameterize {
            if let Some(n) = ast::int_literal(value).filter(|n| *n >= 0) {
                return d.write_interval_literal(self, &n.to_string(), &unit);
            }
        }
        d.write_interval(self, &mut |c: &mut Converter| c.visit(value), &unit)
    }

    /// `date(...)`, `time(...)` and `datetime(...)`.
    pub(super) fn visit_datetime_constructor(&mut self, name: &str, args: &[IdedExpr]) -> R {
        if let ("time", [x]) = (name, args) {
            let d = self.d;
            return d.write_time_constructor(self, &mut |c: &mut Converter| c.visit(x));
        }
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

    /// Writes the SQL of an accessor.
    fn write_accessor(
        &mut self,
        method: &str,
        obj: &mut dyn FnMut(&mut Converter) -> R,
        tz: Option<&mut dyn FnMut(&mut Converter) -> R>,
    ) -> R {
        let part = accessor_part(method).ok_or_else(|| {
            Error::UnsupportedExpression(format!("unsupported timestamp method {method}"))
        })?;
        let d = self.d;
        d.write_extract(self, part, obj, tz)?;
        if is_zero_based(method) {
            self.w(" - 1");
        }
        Ok(())
    }

    /// Whether the accessor's SQL is more than one term on this dialect,
    /// found by writing it with placeholder operands.
    fn accessor_is_compound(&mut self, method: &str, has_tz: bool) -> Result<bool, Error> {
        let start = self.len();
        let mut obj = |c: &mut Converter| {
            c.w("x");
            Ok(())
        };
        let mut tz = |c: &mut Converter| {
            c.w("z");
            Ok(())
        };
        let tz: Option<&mut dyn FnMut(&mut Converter) -> R> =
            if has_tz { Some(&mut tz) } else { None };
        self.write_accessor(method, &mut obj, tz)?;
        let probe = self.take_from(start);
        Ok(util::has_top_level_operator(&probe))
    }

    /// Whether the dialect's unary minus is more than one term.
    pub(super) fn unary_minus_is_compound(&mut self) -> bool {
        let start = self.len();
        let d = self.d;
        let _ = d.write_unary_minus(self, &mut |c: &mut Converter| {
            c.w("x");
            Ok(())
        });
        let probe = self.take_from(start);
        util::has_top_level_operator(&probe)
    }

    /// A timestamp accessor such as `x.getMonth()`; as an operand of
    /// arithmetic, in parentheses where its SQL is more than one term.
    pub(super) fn visit_timestamp_extract(
        &mut self,
        obj: &IdedExpr,
        method: &str,
        args: &[IdedExpr],
        arithmetic_operand: bool,
    ) -> R {
        // The operand of the accessor is not an operand of the division.
        let saved = (self.json_int_cast, self.int_division_operand);
        let integer = if self.is_duration_value(obj) {
            self.d.duration_total_is_integer()
        } else {
            self.d.accessor_is_integer()
        };
        let cast = self.int_division_operand && !integer;
        self.json_int_cast = false;
        self.int_division_operand = false;
        let result = if cast {
            // An operand of integer / or % whose SQL is not an integer
            // (PostgreSQL's EXTRACT is a numeric) is cast, so that the
            // division truncates: one term, which takes no parentheses.
            self.w("CAST(");
            let r = self.write_timestamp_extract(obj, method, args, false);
            let t = self.d.type_name("int");
            self.w(" AS ");
            self.w(&t);
            self.w(")");
            r
        } else {
            self.write_timestamp_extract(obj, method, args, arithmetic_operand)
        };
        (self.json_int_cast, self.int_division_operand) = saved;
        result
    }

    fn write_timestamp_extract(
        &mut self,
        obj: &IdedExpr,
        method: &str,
        args: &[IdedExpr],
        arithmetic_operand: bool,
    ) -> R {
        if self.is_duration_value(obj) {
            return self.write_duration_accessor(obj, method, arithmetic_operand);
        }
        let tz_arg = args.first();
        let wrap = arithmetic_operand && self.accessor_is_compound(method, tz_arg.is_some())?;
        if wrap {
            self.w("(");
        }
        // The value is a function argument, where nothing outside binds to
        // it; with a time zone it is followed by AT TIME ZONE, which binds
        // more tightly than arithmetic.
        let parens = tz_arg.is_some() && ast::is_binary_or_ternary(obj);
        let mut write_obj = |c: &mut Converter| {
            if parens {
                c.w("(");
                c.visit(obj)?;
                c.w(")");
                return Ok(());
            }
            c.visit(obj)
        };
        match tz_arg {
            Some(tz) => {
                let mut write_tz = |c: &mut Converter| c.visit(tz);
                self.write_accessor(method, &mut write_obj, Some(&mut write_tz))?;
            }
            None => self.write_accessor(method, &mut write_obj, None)?,
        }
        if wrap {
            self.w(")");
        }
        Ok(())
    }

    /// An accessor of a duration: its total length in the unit, truncated
    /// toward zero (SPEC.md, "Duration accessors"); refused where a
    /// duration is not a value. As an operand of arithmetic, in parentheses
    /// where it is more than one term.
    fn write_duration_accessor(
        &mut self,
        obj: &IdedExpr,
        method: &str,
        arithmetic_operand: bool,
    ) -> R {
        let micros = match method {
            "getHours" => 3_600_000_000,
            "getMinutes" => 60_000_000,
            "getSeconds" => 1_000_000,
            "getMilliseconds" => 1_000,
            _ => {
                return Err(Error::UnsupportedExpression(format!(
                    "{method}() is not an accessor of a duration"
                )));
            }
        };
        let d = self.d;
        if !d.supports_duration_values() {
            return Err(self.duration_value_error());
        }
        let wrap = arithmetic_operand && {
            let start = self.len();
            d.write_duration_total(
                self,
                &mut |c: &mut Converter| {
                    c.w("x");
                    Ok(())
                },
                micros,
            )?;
            let probe = self.take_from(start);
            util::has_top_level_operator(&probe)
        };
        if wrap {
            self.w("(");
        }
        // The duration is an operand of + on BigQuery and Spark.
        let parens = ast::is_binary_or_ternary(obj);
        d.write_duration_total(
            self,
            &mut |c: &mut Converter| {
                if parens && !c.d.duration_total_takes_bare_operand() {
                    c.w("(");
                    c.visit(obj)?;
                    c.w(")");
                    return Ok(());
                }
                c.visit(obj)
            },
            micros,
        )?;
        if wrap {
            self.w(")");
        }
        Ok(())
    }

    /// Whether `e` is a duration or an interval.
    pub(super) fn is_duration_expression(&self, e: &IdedExpr) -> bool {
        if is_accessor_call(e) {
            return false;
        }
        if let Some((f, _)) = ast::function(e) {
            return matches!(f, "duration" | "interval");
        }
        children(e)
            .into_iter()
            .any(|x| self.is_duration_expression(x))
    }

    /// Whether `e` is a duration value: `duration(s)`, the sum, difference
    /// or negation of durations, or the difference of two timestamps. A
    /// timestamp plus or minus a duration is a timestamp, not a duration.
    pub(super) fn is_duration_value(&self, e: &IdedExpr) -> bool {
        if let Some((f, _)) = ast::function(e) {
            return f == "duration";
        }
        if let Some((l, r)) = ast::binary(e, op::ADD) {
            return self.is_duration_value(l) && self.is_duration_value(r);
        }
        if let Some((l, r)) = ast::binary(e, op::SUBTRACT) {
            return (self.is_duration_value(l) && self.is_duration_value(r))
                || (self.is_timestamp_expression(l) && self.is_timestamp_expression(r));
        }
        if let Some(x) = ast::unary(e, op::NEGATE) {
            return self.is_duration_value(x);
        }
        if let Some((op::CONDITIONAL, None, [_, a, b])) = ast::call(e) {
            return self.is_duration_value(a) && self.is_duration_value(b);
        }
        false
    }

    /// Whether `lhs + rhs` or `lhs - rhs` is arithmetic on times.
    pub(super) fn is_timestamp_or_duration_context(&self, lhs: &IdedExpr, rhs: &IdedExpr) -> bool {
        tree_has_temporal(lhs) || tree_has_temporal(rhs)
    }

    /// `value <op> duration`. A sum or difference of durations moves `value`
    /// by each in turn, with the sign each has in the whole: `x - (d1 + d2)`
    /// is `x - d1 - d2` (SPEC.md, "A timestamp moved by a computed
    /// duration").
    pub(super) fn write_temporal_arithmetic(
        &mut self,
        op_sql: &'static str,
        value: &IdedExpr,
        duration: &IdedExpr,
    ) -> R {
        let kind = self.date_kind(value).unwrap_or(DateKind::Timestamp);
        let moves = self
            .duration_moves(op_sql, duration)
            .unwrap_or_else(|| vec![(op_sql, duration, 0)]);
        self.write_moves(kind, value, &moves)
    }

    /// `value` moved by each of `moves`, the last outermost.
    fn write_moves(&mut self, kind: DateKind, value: &IdedExpr, moves: &[Move<'_>]) -> R {
        let Some((&(op_sql, duration, extra), rest)) = moves.split_last() else {
            return self.visit(value);
        };
        let d = self.d;
        let conditional = is_conditional(duration);
        if conditional && !d.supports_conditional_durations() {
            return Err(Error::UnsupportedDialectFeature(format!(
                "a conditional duration is not supported: {} has no interval value for CASE ... END",
                d.display_name()
            )));
        }
        let mut write_value = |c: &mut Converter| c.write_moves(kind, value, rest);
        let mut write_duration = |c: &mut Converter| c.visit_move_duration(duration, extra);
        if kind == DateKind::Timestamp
            && (conditional || matches!(ast::function(duration), Some(("interval", _))))
        {
            // A CEL timestamp plus or minus interval() (SPEC.md,
            // "Intervals"), or a conditional of durations, an interval value
            // (BigQuery: the TIMESTAMP + INTERVAL operator).
            return d.write_timestamp_interval_arithmetic(
                self,
                op_sql,
                &mut write_value,
                &mut write_duration,
            );
        }
        d.write_temporal_arithmetic(self, op_sql, kind, &mut write_value, &mut write_duration)
    }

    /// The duration of a move, `extra` levels below the node it is visited
    /// from (the sums a duration was taken out of), and in parentheses if it
    /// is a conditional.
    fn visit_move_duration(&mut self, duration: &IdedExpr, extra: usize) -> R {
        self.depth += extra;
        let conditional = is_conditional(duration);
        if conditional {
            self.w("(");
        }
        let result = self.visit(duration);
        if conditional {
            self.w(")");
        }
        self.depth -= extra;
        result
    }

    /// The moves of `op_sql duration` where `duration` is a sum or difference
    /// of durations (a `duration()`, an `interval()`, a conditional of
    /// durations, or a negation of one): each with its sign in the whole and
    /// how many sums deep it is, in order. `None` for anything else. One
    /// pass over the sums.
    pub(super) fn duration_moves<'e>(
        &self,
        op_sql: &'static str,
        duration: &'e IdedExpr,
    ) -> Option<Vec<Move<'e>>> {
        if ast::binary(duration, op::ADD).is_none() && ast::binary(duration, op::SUBTRACT).is_none()
        {
            return None;
        }
        let flip = |s: &'static str| if s == "+" { "-" } else { "+" };
        let mut moves = Vec::new();
        // Right operands are pushed first, so the leftmost is taken first.
        let mut stack = vec![(op_sql, duration, 0usize)];
        while let Some((sign, e, level)) = stack.pop() {
            if let Some((l, r)) = ast::binary(e, op::ADD) {
                stack.push((sign, r, level + 1));
                stack.push((sign, l, level + 1));
            } else if let Some((l, r)) = ast::binary(e, op::SUBTRACT) {
                stack.push((flip(sign), r, level + 1));
                stack.push((sign, l, level + 1));
            } else if let Some(x) = ast::unary(e, op::NEGATE) {
                stack.push((flip(sign), x, level + 1));
            } else if matches!(ast::function(e), Some(("duration" | "interval", _)))
                || (is_conditional(e) && self.is_duration_expression(e))
            {
                moves.push((sign, e, level));
            } else {
                return None;
            }
        }
        Some(moves)
    }

    /// Whether `e` is known to be a CEL timestamp: `timestamp(x)`, a column
    /// declared `timestamp...` (or, with no declaration, named as one of
    /// `TIMESTAMP_NAMES`), or such a value plus or minus a duration
    /// ([`Converter::timestamp_move`]). A date, a datetime or a time is not.
    pub(super) fn is_timestamp_expression(&self, e: &IdedExpr) -> bool {
        if let Some((f, args)) = ast::function(e) {
            return f == "timestamp" && args.len() == 1;
        }
        if ast::binary(e, op::ADD).is_some() || ast::binary(e, op::SUBTRACT).is_some() {
            return self.timestamp_move(e).is_some();
        }
        if let Some(name) = ast::ident(e) {
            return match self.declared_type(e) {
                Some(t) => t.starts_with("timestamp"),
                None => !self.is_comprehension_var(name) && TIMESTAMP_NAMES.contains(&name),
            };
        }
        if let Some((obj, field)) = ast::select(e) {
            if let Some(t) = self.declared_type(e) {
                return t.starts_with("timestamp");
            }
            return TIMESTAMP_NAMES.contains(&field)
                && !self.is_json_variable_root(self.root_ident(obj));
        }
        false
    }

    /// One move of a timestamp: for `x + d`, `d + x` or `x - d`, with `x` a
    /// timestamp and `d` a duration or an interval that is not itself a
    /// timestamp (`created_at + duration("1h")` holds a duration but is a
    /// timestamp, never the duration of a move), `x`, the operator and `d`.
    fn timestamp_move<'e>(
        &self,
        e: &'e IdedExpr,
    ) -> Option<(&'e IdedExpr, &'static str, &'e IdedExpr)> {
        if let Some((l, r)) = ast::binary(e, op::ADD) {
            return self.timestamp_move_of(op::ADD, l, r);
        }
        let (l, r) = ast::binary(e, op::SUBTRACT)?;
        self.timestamp_move_of(op::SUBTRACT, l, r)
    }

    /// [`Converter::timestamp_move`] of `l <f> r`. Each operand is classified
    /// once, so a chain of `n` moves is read in time polynomial in `n`
    /// (classifying an operand twice at each level made it exponential).
    pub(super) fn timestamp_move_of<'e>(
        &self,
        f: &str,
        l: &'e IdedExpr,
        r: &'e IdedExpr,
    ) -> Option<(&'e IdedExpr, &'static str, &'e IdedExpr)> {
        let is_duration = |e: &IdedExpr| self.is_duration_expression(e);
        if self.is_timestamp_expression(l) {
            let op_sql = if f == op::ADD { "+" } else { "-" };
            return (is_duration(r) && !self.is_timestamp_expression(r)).then_some((l, op_sql, r));
        }
        // For +, the duration may come first; l is not a timestamp.
        (f == op::ADD && is_duration(l) && self.is_timestamp_expression(r)).then_some((r, "+", l))
    }

    /// For `timestamp(x)` of an `x` that is already a timestamp, `x`.
    fn identity_timestamp_cast<'e>(&self, e: &'e IdedExpr) -> Option<&'e IdedExpr> {
        match ast::function(e) {
            Some(("timestamp", [arg])) if self.is_timestamp_expression(arg) => Some(arg),
            _ => None,
        }
    }

    /// An operand of a comparison of two timestamps on SQLite, through
    /// `SqlDialect::write_timestamp_comparison_operand`: the timestamp (the
    /// argument of `timestamp(x)` as it is written, a literal string or any
    /// other expression), and the modifiers of the durations added to or
    /// subtracted from it (SPEC.md, "Timestamp comparisons on SQLite").
    ///
    /// The operand is normalized from the top down: a move gives a modifier
    /// and goes on with the timestamp moved, and `timestamp(ts)` of a
    /// timestamp, an identity cast, goes on with `ts`, in any order
    /// (`timestamp(created_at + d) - e` is `julianday(created_at, m, n)`).
    /// Entering the operand and each step counts one level toward the depth
    /// limit and runs the checks of [`Converter::visit`], as visiting that
    /// node would; a duration is visited at the depth of its move, and what
    /// is left is written without being counted again.
    pub(super) fn write_julian_day_operand(&mut self, e: &IdedExpr) -> R {
        let start = self.depth;
        let result = self.write_julian_day_operand_counted(e);
        self.depth = start;
        result
    }

    fn write_julian_day_operand_counted(&mut self, e: &IdedExpr) -> R {
        self.depth += 1;
        self.check_limits()?;
        let mut value = e;
        // Outermost first, with the depth of the node of each move.
        let mut moves: Vec<(&'static str, &IdedExpr, usize)> = Vec::new();
        loop {
            if let Some((next, op_sql, dur)) = self.timestamp_move(value) {
                // A sum of durations is a modifier per duration, in order
                // (the list is reversed below).
                match self.duration_moves(op_sql, dur) {
                    Some(steps) => moves.extend(
                        steps
                            .into_iter()
                            .rev()
                            .map(|(op_sql, dur, extra)| (op_sql, dur, self.depth + extra)),
                    ),
                    None => moves.push((op_sql, dur, self.depth)),
                }
                value = next;
            } else if let Some(arg) = self.identity_timestamp_cast(value) {
                value = arg;
            } else {
                break;
            }
            self.depth += 1;
            self.check_limits()?;
        }
        moves.reverse();
        // timestamp(x) of anything else is julianday(x), the literal or
        // other string as it is: julianday(datetime(x)) would drop a
        // fraction of a second. x is a child of the timestamp() node.
        let cast_arg = match ast::function(value) {
            Some(("timestamp", [arg])) => Some(arg),
            _ => None,
        };
        let literal = cast_arg.and_then(ast::string_literal);
        let unix_seconds = literal.is_none() && cast_arg.is_some_and(|a| self.is_int_expression(a));
        let mut writers: Vec<_> = moves
            .iter()
            .map(|&(_, dur, depth)| {
                move |c: &mut Converter| {
                    let saved = c.depth;
                    c.depth = depth;
                    let result = c.visit_move_duration(dur, 0);
                    c.depth = saved;
                    result
                }
            })
            .collect();
        let mut shifts: Vec<(&str, F)> = moves
            .iter()
            .zip(writers.iter_mut())
            .map(|(&(op_sql, _, _), w)| (op_sql, w as F))
            .collect();
        let d = self.d;
        d.write_timestamp_comparison_operand(
            self,
            &mut |c: &mut Converter| match cast_arg {
                Some(arg) if unix_seconds => c.visit_json_int_cast(arg),
                Some(arg) => c.visit(arg),
                None => c.visit_inner(value),
            },
            &mut shifts,
            literal,
            unix_seconds,
        )
    }

    /// What `e` is known to be, if a date, a datetime or a time.
    fn date_kind(&self, e: &IdedExpr) -> Option<DateKind> {
        if let Some((f, _)) = ast::function(e) {
            return match f {
                "date" | "current_date" => Some(DateKind::Date),
                "datetime" | "current_datetime" => Some(DateKind::DateTime),
                "time" => Some(DateKind::Time),
                _ => None,
            };
        }
        if let Some((l, r)) = ast::binary(e, op::ADD) {
            if self.is_duration_expression(r) {
                return self.date_kind(l);
            }
            if self.is_duration_expression(l) {
                return self.date_kind(r);
            }
            return None;
        }
        if let Some((l, r)) = ast::binary(e, op::SUBTRACT) {
            return if self.is_duration_expression(r) {
                self.date_kind(l)
            } else {
                None
            };
        }
        match self.declared_type(e).as_deref() {
            Some("date") => Some(DateKind::Date),
            Some("datetime") => Some(DateKind::DateTime),
            Some("time") => Some(DateKind::Time),
            _ => None,
        }
    }
}

/// One move of a timestamp: the operator, the duration, and how many sums
/// deep the duration is below the node of the move.
pub(super) type Move<'e> = (&'static str, &'e IdedExpr, usize);

fn is_conditional(e: &IdedExpr) -> bool {
    matches!(ast::call(e), Some((op::CONDITIONAL, None, [_, _, _])))
}

/// Whether `e` holds a timestamp, a date, a time or a duration.
fn tree_has_temporal(e: &IdedExpr) -> bool {
    if is_accessor_call(e) {
        // created_at.getMonth() is an int.
        return false;
    }
    if let Some((f, _)) = ast::function(e) {
        return TEMPORAL_FUNCTIONS.contains(&f);
    }
    if let Some(name) = ast::ident(e) {
        return TEMPORAL_NAMES.contains(&name);
    }
    children(e).into_iter().any(tree_has_temporal)
}
