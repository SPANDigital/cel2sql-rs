//! Timestamps, durations, and the SQL date and time values of the
//! `sql-datetime` environment.

use cel::IdedExpr;
use cel::common::ast::Expr;

use super::Converter;
use crate::ast::{self, op};
use crate::dialect::{DateKind, R};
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
const TEMPORAL_FUNCTIONS: &[&str] = &[
    "duration",
    "interval",
    "timestamp",
    "date",
    "time",
    "datetime",
    "current_date",
    "current_datetime",
];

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

    /// Whether `lhs + rhs` or `lhs - rhs` is arithmetic on times.
    pub(super) fn is_timestamp_or_duration_context(&self, lhs: &IdedExpr, rhs: &IdedExpr) -> bool {
        tree_has_temporal(lhs) || tree_has_temporal(rhs)
    }

    /// `value <op> duration`.
    pub(super) fn write_temporal_arithmetic(
        &mut self,
        op_sql: &str,
        value: &IdedExpr,
        duration: &IdedExpr,
    ) -> R {
        let kind = self.date_kind(value).unwrap_or(DateKind::Timestamp);
        let d = self.d;
        d.write_temporal_arithmetic(
            self,
            op_sql,
            kind,
            &mut |c: &mut Converter| c.visit(value),
            &mut |c: &mut Converter| c.visit(duration),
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
