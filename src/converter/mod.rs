//! The converter: a walk over the parsed CEL expression that writes SQL.
//!
//! The structure follows the Go library (`cel2sql.go`): one visit method per
//! kind of expression, operators dispatched by name, comprehensions
//! recognised by the shape the macros expand to, and parentheses written
//! where operator precedence needs them. Without a type checker, what a
//! column is (JSON, a list, a boolean) is decided from the schemas and JSON
//! variables of [`Options`], as the Python library decides it.
//!
//! Three properties of the place an expression is written decide its form
//! (conformance SPEC.md):
//!
//! - **top**: nothing but `AND` and `OR` stands between a condition and the
//!   top of the `WHERE` clause, or of a comprehension subquery's `WHERE`.
//!   There FALSE and NULL select the same rows, and a condition keeps its
//!   plain form; elsewhere it must be NULL exactly where CEL fails ("Missing
//!   keys and JSON null", "NULL columns").
//! - **whole**: nothing in the same SQL expression precedes it: the whole
//!   condition, or the whole of a parenthesized group (DuckDB's JSON access).
//! - **value**: it is a value rather than a condition: a conditional, or an
//!   operand of a comparison.

mod comprehensions;
mod json;
mod key_chains;
mod names;
mod negation;
mod null_lists;
mod strings;
mod timestamps;
mod types;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use cel::IdedExpr;
use cel::common::ast::{EntryExpr, Expr, LiteralValue};

use crate::ast::{self, op};
use crate::dialect::{F, JsonKind, R, SqlDialect};
use crate::error::Error;
use crate::schema::FieldSchema;
use crate::util;
use crate::{Options, Value};

/// The deepest comprehensions may nest.
const MAX_COMPREHENSION_DEPTH: usize = 3;
/// The longest byte literal written inline.
const MAX_BYTE_ARRAY_LENGTH: usize = 10_000;

/// The operator of the negation of a comparison.
fn inverse_relation(op: &str) -> Option<&'static str> {
    Some(match op {
        op::EQUALS => op::NOT_EQUALS,
        op::NOT_EQUALS => op::EQUALS,
        op::LESS => op::GREATER_EQUALS,
        op::GREATER_EQUALS => op::LESS,
        op::GREATER => op::LESS_EQUALS,
        op::LESS_EQUALS => op::GREATER,
        _ => return None,
    })
}

/// The SQL of a comparison operator.
fn sql_comparison(op: &str) -> Option<&'static str> {
    Some(match op {
        op::EQUALS => "=",
        op::NOT_EQUALS => "!=",
        op::LESS => "<",
        op::LESS_EQUALS => "<=",
        op::GREATER => ">",
        op::GREATER_EQUALS => ">=",
        _ => return None,
    })
}

fn is_comparison(f: &str) -> bool {
    sql_comparison(f).is_some()
}

pub(crate) struct Converter {
    out: String,
    d: &'static dyn SqlDialect,
    opts: Options,
    parameterize: bool,
    params: Vec<Value>,
    param_count: usize,
    /// The length the bound string and bytes values would have written
    /// inline: they count toward the output length limit, so that a long
    /// literal is refused by the parameterized conversion as by the inline
    /// one (SPEC.md, "Limits").
    param_text_length: usize,
    depth: usize,
    comprehension_depth: usize,
    /// Iteration variables in scope, with how many comprehensions bind each.
    comprehension_vars: HashMap<String, usize>,
    /// Iteration variables bound to the elements of a JSON array of objects,
    /// each a JSON value, and whether the array is jsonb.
    json_element_vars: HashMap<String, bool>,
    /// Iteration variables over a repeated field whose schema describes one
    /// element, and those fields.
    iter_var_fields: HashMap<String, Vec<FieldSchema>>,
    /// Iteration variables bound to the rows of a derived table of the
    /// result of `map()`/`filter()`, whose column is `value`.
    derived_table_vars: HashSet<String>,
    /// Of `derived_table_vars`, those whose body reads a bare column named
    /// `value`: the derived table's column is `` `$value` `` there.
    derived_private_vars: HashSet<String>,
    /// The outer bindings of each bound iteration variable's name.
    binding_stack: Vec<SavedBinding>,
    /// Iteration variables bound, as JSON, to the elements of a JSON list
    /// whose type says nothing of its elements.
    dyn_element_vars: HashSet<String>,
    /// Indexes into a `dyn` loop element whose comparison is being written
    /// under its JSON type test.
    dyn_index_guarded: HashSet<u64>,
    /// The variables of the Spark lambdas whose body is being written,
    /// innermost last, each with whether its body is in null-safe scope (see
    /// `in_null_safe_scope`).
    lambda_bindings: Vec<(String, bool)>,
    /// Nodes (by id) that nothing precedes in the SQL.
    whole: HashSet<u64>,
    /// Nodes (by id) that are an operand of AND.
    and_operands: HashSet<u64>,
    /// Conditions (by id) at the top.
    top: HashSet<u64>,
    /// Nodes (by id) that are an operand of a comparison or `in`.
    relation_operands: HashSet<u64>,
    /// Nodes (by id) that are the operand of NOT.
    not_operands: HashSet<u64>,
    /// Nodes (by id) that are the operand of a NOT that is at the top.
    top_not_operands: HashSet<u64>,
    /// Conditions (by id) of a conditional's CASE.
    case_conditions: HashSet<u64>,
    /// Operands (by id) of a comparison of two timestamps on a dialect that
    /// compares their julianday() (SQLite); see `write_julian_day_operand`.
    julian_operands: HashSet<u64>,
    /// Above zero while writing a value rather than a condition.
    value_depth: usize,
    /// True while writing an operand of integer `/` or `%`, or the argument
    /// of `timestamp()` of an int, through arithmetic only: a JSON int there
    /// is cast to the integer type (SPEC.md, "JSON numbers").
    json_int_cast: bool,
    /// True while writing an operand of integer `/` or `%`, through
    /// arithmetic only: a timestamp accessor whose SQL is not an integer
    /// (PostgreSQL's EXTRACT is a numeric) is cast to the integer type, so
    /// that the division truncates.
    int_division_operand: bool,
    /// `is_int_expression` by (node id, iteration variables in scope), so
    /// that asking at every level of nested arithmetic stays linear.
    int_memo: RefCell<HashMap<(u64, usize), bool>>,
    /// Whether an index expression is a computed list index into JSON
    /// (`index_step`), by (node id, iteration variables in scope): a chain
    /// is collected many times, and its index once.
    index_memo: RefCell<HashMap<(u64, usize), bool>>,
    /// Whether the JSON value being read is `jsonb` on PostgreSQL, for the
    /// test that a trailing list index reads a list (SPEC.md, "JSON key
    /// chains", "An index reads only a list"). Set around each read.
    pub(crate) root_jsonb: bool,
    /// Whether the argument of the `json_each` being written reads a column
    /// named as one of `json_each`'s own, not qualified, which SQLite would
    /// read as its own hidden column; decided from the AST by
    /// [`Converter::reads_bare_json_each_column`].
    pub(crate) json_each_arg_captured: bool,
    /// The number of failure tests written (`write_failure_test`), and of
    /// JSON-null forms that are NULL where a value is missing (the two-values
    /// form, `AND e IS NOT NULL`), to tell whether a Spark `filter()`
    /// predicate can fail.
    failure_tests: usize,
    /// `has_list_null_test` by (node id, iteration variables in scope).
    list_null_memo: RefCell<HashMap<(u64, usize), bool>>,
    /// Whether a node, or one below it, has a name of the form of the Spark
    /// `filter()` accumulator (`accumulator_name`), by node id.
    accumulator_name_memo: RefCell<HashMap<u64, bool>>,
    /// `accumulator_like_names` by node id.
    accumulator_names_memo: RefCell<HashMap<u64, comprehensions::AccumulatorNames>>,
    /// Concatenations (by id) inside the NULL-list guard of an enclosing one
    /// (SPEC.md, "NULL lists in a concatenation").
    covered_concats: HashSet<u64>,
    /// Operands (by id) of a `+` written as string concatenation: an index
    /// there is a string, by the other operand (SPEC.md, "Addition and
    /// concatenation").
    concat_operands: HashSet<u64>,
    /// The last id given to a node the converter built itself.
    synthetic_id: u64,
    /// True while writing the JSON-null test of a `dyn` value beside another
    /// value that can be null, which must be NULL for a missing key (SPEC.md,
    /// "Missing keys and JSON null", "Two values that can be null").
    two_values_null_test: bool,
    /// The identifiers the expression uses free, and the columns they are
    /// written as, in lower case; collected only where no variable names are
    /// declared (`Options::variables`; see `names_environment_variable`).
    expression_names: HashSet<String>,
}

/// What an iteration variable's name was bound to before a comprehension
/// bound it again.
struct SavedBinding {
    json_element: Option<bool>,
    fields: Option<Vec<FieldSchema>>,
    derived: bool,
    derived_private: bool,
    dyn_element: bool,
}

impl Converter {
    pub(crate) fn new(opts: &Options, parameterize: bool) -> Result<Self, Error> {
        if opts.validate_schema && opts.schemas.is_empty() {
            return Err(Error::InvalidSchema(
                "schema validation requires at least one schema".into(),
            ));
        }
        Ok(Self {
            out: String::new(),
            d: opts.dialect.sql(),
            opts: opts.clone(),
            parameterize,
            params: Vec::new(),
            param_count: opts.param_start_index.max(1) - 1,
            param_text_length: 0,
            depth: 0,
            comprehension_depth: 0,
            comprehension_vars: HashMap::new(),
            json_element_vars: HashMap::new(),
            iter_var_fields: HashMap::new(),
            derived_table_vars: HashSet::new(),
            derived_private_vars: HashSet::new(),
            binding_stack: Vec::new(),
            dyn_element_vars: HashSet::new(),
            dyn_index_guarded: HashSet::new(),
            lambda_bindings: Vec::new(),
            whole: HashSet::new(),
            and_operands: HashSet::new(),
            top: HashSet::new(),
            relation_operands: HashSet::new(),
            not_operands: HashSet::new(),
            top_not_operands: HashSet::new(),
            case_conditions: HashSet::new(),
            julian_operands: HashSet::new(),
            value_depth: 0,
            json_int_cast: false,
            int_division_operand: false,
            int_memo: RefCell::new(HashMap::new()),
            index_memo: RefCell::new(HashMap::new()),
            root_jsonb: true,
            json_each_arg_captured: false,
            list_null_memo: RefCell::new(HashMap::new()),
            accumulator_name_memo: RefCell::new(HashMap::new()),
            accumulator_names_memo: RefCell::new(HashMap::new()),
            failure_tests: 0,
            two_values_null_test: false,
            expression_names: HashSet::new(),
            covered_concats: HashSet::new(),
            concat_operands: HashSet::new(),
            // Above any id the parser gives.
            synthetic_id: 1 << 48,
        })
    }

    /// Converts `root`, the whole condition.
    pub(crate) fn run(&mut self, root: &IdedExpr) -> Result<String, Error> {
        if self.opts.variables.is_empty() {
            self.expression_names = self.free_names(root);
        }
        // An iteration variable that differs only in case from a name read
        // inside its comprehension takes a generated name.
        let renamed = self.rename_case_collisions(root);
        let root = renamed.as_ref().unwrap_or(root);
        // A string index of a JSON value is the field of its name (SPEC.md,
        // "JSON key chains").
        let folded = self.fold_key_chains(root)?;
        let root = folded.as_ref().unwrap_or(root);
        self.mark_whole(root);
        self.mark_top(root);
        self.visit_predicate(root)?;
        self.check_limits()?;
        Ok(std::mem::take(&mut self.out))
    }

    pub(crate) fn into_params(self) -> Vec<Value> {
        self.params
    }

    // ---- Output ----

    /// Whether the JSON-null test being written is that of a `dyn` value
    /// beside another value that can be null: it must be NULL, not FALSE, for
    /// a missing key (Spark's `schema_of_variant(...) = 'VOID'`).
    pub(crate) fn two_values_null_test(&self) -> bool {
        self.two_values_null_test
    }

    /// The identifiers `root` uses free (not bound by a comprehension inside
    /// it), and the columns they are written as, in lower case. One pass with
    /// an explicit stack, so that a deep expression cannot overflow it before
    /// the depth limit is checked.
    fn free_names(&self, root: &IdedExpr) -> HashSet<String> {
        enum Task<'a> {
            Visit(&'a IdedExpr),
            Bind(Vec<&'a str>),
            Unbind(usize),
        }
        let mut names = HashSet::new();
        let mut bound: Vec<&str> = Vec::new();
        let mut stack = vec![Task::Visit(root)];
        while let Some(task) = stack.pop() {
            let e = match task {
                Task::Visit(e) => e,
                Task::Bind(vars) => {
                    bound.extend(vars);
                    continue;
                }
                Task::Unbind(n) => {
                    bound.truncate(n);
                    continue;
                }
            };
            match &e.expr {
                Expr::Ident(name) => {
                    if !bound.contains(&name.as_str()) {
                        names.insert(name.to_ascii_lowercase());
                        if let Some((_, column)) =
                            self.opts.column_aliases.iter().find(|(n, _)| n == name)
                        {
                            names.insert(column.to_ascii_lowercase());
                        }
                    }
                }
                Expr::Select(s) => stack.push(Task::Visit(&s.operand)),
                Expr::Call(c) => {
                    stack.extend(c.args.iter().rev().map(Task::Visit));
                    stack.extend(c.target.as_deref().map(Task::Visit));
                }
                Expr::List(l) => stack.extend(l.elements.iter().map(Task::Visit)),
                Expr::Map(m) => {
                    for entry in &m.entries {
                        match &entry.expr {
                            EntryExpr::MapEntry(me) => {
                                stack.push(Task::Visit(&me.key));
                                stack.push(Task::Visit(&me.value));
                            }
                            EntryExpr::StructField(sf) => stack.push(Task::Visit(&sf.value)),
                        }
                    }
                }
                Expr::Struct(st) => {
                    for entry in &st.entries {
                        match &entry.expr {
                            EntryExpr::MapEntry(me) => {
                                stack.push(Task::Visit(&me.key));
                                stack.push(Task::Visit(&me.value));
                            }
                            EntryExpr::StructField(sf) => stack.push(Task::Visit(&sf.value)),
                        }
                    }
                }
                Expr::Comprehension(c) => {
                    // Popped in reverse: the range and the start in the outer
                    // scope, then the body with the variables bound.
                    stack.push(Task::Unbind(bound.len()));
                    for x in [&c.result, &c.loop_step, &c.loop_cond] {
                        stack.push(Task::Visit(x));
                    }
                    let mut vars = vec![c.iter_var.as_str(), c.accu_var.as_str()];
                    vars.extend(c.iter_var2.as_deref());
                    stack.push(Task::Bind(vars));
                    stack.push(Task::Visit(&c.accu_init));
                    stack.push(Task::Visit(&c.iter_range));
                }
                _ => {}
            }
        }
        names
    }

    /// Writes `s`.
    pub(crate) fn w(&mut self, s: &str) {
        self.out.push_str(s);
    }

    /// The length of the SQL written so far.
    pub(crate) fn len(&self) -> usize {
        self.out.len()
    }

    /// Removes and returns what was written from `start` on.
    pub(crate) fn take_from(&mut self, start: usize) -> String {
        self.out.split_off(start)
    }

    /// Whether `e` reads, not qualified, a column named as a column of
    /// `json_each` (`key`, `value`, `type`, `atom`, `id`, `parent`,
    /// `fullkey`, `path`, `json`, `root`, without regard to ASCII case): a
    /// variable of the environment, a column alias resolved. An iteration
    /// variable and a table are written qualified. Read from the AST
    /// (SPEC.md, "Columns of a loop source").
    pub(crate) fn reads_bare_json_each_column(&self, e: &IdedExpr) -> bool {
        const ARGUMENT_COLUMNS: &[&str] = &[
            "key", "value", "type", "atom", "id", "parent", "fullkey", "path", "json", "root",
        ];
        self.reads_bare_column(e, ARGUMENT_COLUMNS)
    }

    /// Whether `e` reads an unqualified column, after column aliases, named
    /// one of `names` (ignoring case), not a comprehension variable nor a
    /// table; from the AST.
    pub(crate) fn reads_bare_column(&self, e: &IdedExpr, names: &[&str]) -> bool {
        let mut found = false;
        ast::walk(e, &mut |x| {
            if found {
                return;
            }
            let Some(name) = ast::ident(x) else {
                return;
            };
            if self.is_comprehension_var(name)
                || (self.schema(name).is_some() && !self.is_json_variable_root(Some(name)))
            {
                return;
            }
            let resolved = self
                .opts
                .column_aliases
                .iter()
                .find(|(n, _)| n == name)
                .map_or(name, |(_, column)| column.as_str());
            found = names.iter().any(|c| c.eq_ignore_ascii_case(resolved));
        });
        found
    }

    /// Runs `f` with [`Converter::json_each_arg_captured`] set for the
    /// argument `arg`, restored after.
    pub(crate) fn with_json_each_arg<T>(
        &mut self,
        arg: &IdedExpr,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let captured = self.reads_bare_json_each_column(arg);
        let saved = std::mem::replace(&mut self.json_each_arg_captured, captured);
        let result = f(self);
        self.json_each_arg_captured = saved;
        result
    }

    fn check_limits(&self) -> R {
        if self.depth > self.opts.max_depth {
            return Err(Error::LimitExceeded(format!(
                "depth {} exceeds limit {}",
                self.depth, self.opts.max_depth
            )));
        }
        if self.out.len() + self.param_text_length > self.opts.max_output_length {
            return Err(Error::LimitExceeded(format!(
                "output length exceeds limit {}",
                self.opts.max_output_length
            )));
        }
        Ok(())
    }

    /// The depth limit along a chain of fields and indexes whose top is
    /// `e`, at the current depth: each step is one level, and the root one
    /// more, even where the chain is written as one JSON path (SPEC.md,
    /// "Limits", "Steps of a chain"). The walk stops as soon as the limit is
    /// passed.
    fn check_chain_depth(&self, e: &IdedExpr) -> R {
        let exceeded = || {
            Err(Error::LimitExceeded(format!(
                "depth exceeds limit {}: a chain of fields and indexes",
                self.opts.max_depth
            )))
        };
        let mut depth = self.depth;
        let mut cur = e;
        loop {
            // Every field and every index is a step, whatever the index: a
            // uint, a double, a computed one, one that reads nothing. A
            // computed index is written where its step is, so its own
            // levels count from there (SPEC.md, "Limits", "Steps of a
            // chain").
            let operand = match &cur.expr {
                cel::common::ast::Expr::Select(s) => &*s.operand,
                _ => match ast::binary(cur, op::INDEX) {
                    Some((obj, index)) => {
                        let room = self.opts.max_depth.saturating_sub(depth);
                        if ast::literal(index).is_none() && ast::height_capped(index, room) > room {
                            return exceeded();
                        }
                        obj
                    }
                    None => break,
                },
            };
            depth += 1;
            if depth > self.opts.max_depth {
                return exceeded();
            }
            cur = operand;
        }
        Ok(())
    }

    /// As [`Converter::check_chain_depth`], for a chain of `steps` steps
    /// below the current depth.
    fn check_chain_steps(&self, steps: usize) -> R {
        if self.depth.saturating_add(steps) > self.opts.max_depth {
            return Err(Error::LimitExceeded(format!(
                "depth exceeds limit {}: a chain of fields and indexes",
                self.opts.max_depth
            )));
        }
        Ok(())
    }

    fn add_param(&mut self, value: Value) -> usize {
        self.param_text_length += match &value {
            Value::String(s) => s.len(),
            Value::Bytes(b) => b.len(),
            _ => 0,
        };
        self.param_count += 1;
        self.params.push(value);
        self.param_count
    }

    fn write_param(&mut self, value: Value) {
        let index = self.add_param(value);
        let d = self.d;
        d.write_param_placeholder(self, index);
    }

    /// A string value, as a string literal is written: bound in the
    /// parameterized conversion, inline otherwise.
    pub(crate) fn write_string_value(&mut self, s: &str) -> R {
        util::validate_no_null_bytes(s, "string literals")?;
        if self.parameterize {
            self.write_param(Value::String(s.to_string()));
        } else {
            let d = self.d;
            d.write_string_literal(self, s);
        }
        Ok(())
    }

    // ---- Position marks ----

    fn mark_top(&mut self, e: &IdedExpr) {
        self.top.insert(e.id);
    }

    fn is_top(&self, e: &IdedExpr) -> bool {
        self.top.contains(&e.id)
    }

    fn mark_whole(&mut self, e: &IdedExpr) {
        self.whole.insert(e.id);
    }

    // ---- Dispatch ----

    /// Writes the expression `e`, one level deeper.
    pub(crate) fn visit(&mut self, e: &IdedExpr) -> R {
        self.depth += 1;
        self.check_limits()?;
        self.check_chain_depth(e)?;
        let result = self.visit_inner(e);
        self.depth -= 1;
        result
    }

    /// Runs `f` one level deeper, as [`Converter::visit`] does.
    fn deeper(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.depth += 1;
        self.check_limits()?;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn visit_inner(&mut self, e: &IdedExpr) -> R {
        // A JSON int is cast through arithmetic only: any other call, or a
        // comprehension, ends it.
        if (self.json_int_cast || self.int_division_operand) && !is_arithmetic_or_index(e) {
            let saved = (self.json_int_cast, self.int_division_operand);
            self.json_int_cast = false;
            self.int_division_operand = false;
            let result = self.visit_node(e);
            (self.json_int_cast, self.int_division_operand) = saved;
            return result;
        }
        self.visit_node(e)
    }

    fn visit_node(&mut self, e: &IdedExpr) -> R {
        match &e.expr {
            Expr::Literal(l) => self.literal(l, true),
            Expr::Ident(name) => {
                self.check_list_of_lists(e)?;
                self.ident(name)
            }
            Expr::Select(s) if s.test => self.visit_has(e, &s.operand, &s.field),
            Expr::Select(s) => {
                self.check_list_of_lists(e)?;
                self.member_dot(e, &s.operand, &s.field)
            }
            Expr::List(l) => {
                self.check_list_of_lists(e)?;
                let d = self.d;
                d.write_array_literal_open(self);
                for (i, x) in l.elements.iter().enumerate() {
                    if i > 0 {
                        self.w(", ");
                    }
                    self.visit(x)?;
                }
                d.write_array_literal_close(self);
                Ok(())
            }
            Expr::Map(m) => {
                let d = self.d;
                d.write_struct_open(self);
                for (i, entry) in m.entries.iter().enumerate() {
                    if i > 0 {
                        self.w(", ");
                    }
                    if let EntryExpr::MapEntry(me) = &entry.expr {
                        self.visit(&me.value)?;
                    }
                }
                d.write_struct_close(self);
                Ok(())
            }
            Expr::Struct(_) => Err(Error::UnsupportedExpression(
                "object construction is not supported".into(),
            )),
            Expr::Comprehension(_) => self.visit_comprehension(e),
            Expr::Call(c) => {
                let args = c.args.as_slice();
                match (c.func_name.as_str(), c.target.as_deref(), args) {
                    (op::CONDITIONAL, None, [cond, a, b]) => self.conditional(cond, a, b),
                    (f @ (op::LOGICAL_AND | op::LOGICAL_OR), None, [l, r]) => {
                        self.logical(e, f, l, r)
                    }
                    (op::LOGICAL_NOT, None, [x]) => self.not(e, x),
                    (op::NEGATE, None, [x]) => self.unary_minus(x),
                    (f, None, [_, _]) if is_comparison(f) || f == op::IN => self.relation(e, false),
                    (f @ (op::ADD | op::SUBTRACT), None, [l, r]) => self.addition(e, f, l, r),
                    (f @ (op::MULTIPLY | op::DIVIDE | op::MODULO), None, [l, r]) => {
                        self.multiplication(f, l, r)
                    }
                    (op::INDEX, None, [obj, index]) => self.member_index(e, obj, index),
                    (name, Some(target), args) => self.method_call(e, name, target, args),
                    (name, None, args) if ast::precedence(name) == 0 => {
                        self.function_call(name, args)
                    }
                    (name, _, _) => Err(Error::UnsupportedExpression(format!(
                        "unsupported operator {name}"
                    ))),
                }
            }
            Expr::Unspecified => Err(Error::UnsupportedExpression(
                "unspecified expression".into(),
            )),
        }
    }

    // ---- Conditions ----

    /// Writes `e` used as a condition: an operand of `AND`/`OR`/`NOT`, a
    /// `CASE WHEN` condition, a comprehension's condition or the whole
    /// condition. A constant goes through the dialect's constant condition,
    /// a boolean column through its boolean field predicate.
    fn visit_predicate(&mut self, e: &IdedExpr) -> R {
        if let Some(value) = self.constant_condition(e) {
            if !(self.is_json_value_in_empty_list(e) && !self.is_top(e)) {
                self.check_folded_names(e)?;
                let d = self.d;
                d.write_constant_condition(self, value);
                return Ok(());
            }
        }
        if !self.is_boolean_field(e) {
            return self.visit(e);
        }
        let d = self.d;
        d.write_boolean_field_predicate(self, &mut |c: &mut Converter| c.visit(e))
    }

    /// Writes the condition of a comprehension subquery, after `WHERE`
    /// (`top`) or inside `NOT (...)`: a whole condition.
    fn visit_condition(&mut self, pred: &IdedExpr, top: bool) -> R {
        self.mark_whole(pred);
        if top {
            self.mark_top(pred);
        }
        self.visit_predicate(pred)
    }

    /// `c ? a : b` is `CASE c WHEN TRUE THEN a WHEN FALSE THEN b END`: NULL
    /// where `c` is, as CEL fails there (SPEC.md, "Conditionals").
    fn conditional(&mut self, cond: &IdedExpr, a: &IdedExpr, b: &IdedExpr) -> R {
        self.value_depth += 1;
        self.case_conditions.insert(cond.id);
        self.w("CASE ");
        self.visit_predicate(cond)?;
        self.w(" WHEN TRUE THEN ");
        self.conditional_branch(a, b)?;
        self.w(" WHEN FALSE THEN ");
        self.conditional_branch(b, a)?;
        self.w(" END");
        self.value_depth -= 1;
        Ok(())
    }

    fn conditional_branch(&mut self, branch: &IdedExpr, other: &IdedExpr) -> R {
        // An empty list branch takes the type of the other branches (SPEC.md,
        // "NULL lists in a concatenation": `'{}'` on PostgreSQL).
        if ast::is_empty_list(branch) && !ast::is_empty_list(other) {
            if let Some(text) = self.d.empty_list_branch() {
                self.check_folded_names(branch)?;
                return self.deeper(|c| {
                    c.w(text);
                    Ok(())
                });
            }
        }
        if ast::int_literal(branch).is_some() && ast::int_literal(other).is_none() {
            let d = self.d;
            return d.write_conditional_int_literal(self, &mut |c: &mut Converter| c.visit(branch));
        }
        self.visit(branch)
    }

    fn logical(&mut self, e: &IdedExpr, f: &str, l: &IdedExpr, r: &IdedExpr) -> R {
        if f == op::LOGICAL_AND {
            self.and_operands.insert(l.id);
            self.and_operands.insert(r.id);
        }
        let top = self.is_top(e);
        for (i, x) in [l, r].into_iter().enumerate() {
            if i == 1 {
                self.w(if f == op::LOGICAL_AND {
                    " AND "
                } else {
                    " OR "
                });
            }
            if top {
                self.mark_top(x);
            }
            if ast::operand_needs_parens(f, x, i == 1) {
                self.w("(");
                self.mark_whole(x);
                self.visit_predicate(x)?;
                self.w(")");
            } else {
                self.visit_predicate(x)?;
            }
        }
        Ok(())
    }

    fn not(&mut self, e: &IdedExpr, x: &IdedExpr) -> R {
        if self.d.pushes_negation_down() {
            return self.visit_negated(x, self.and_operands.contains(&e.id));
        }
        self.not_operands.insert(x.id);
        if self.is_top(e) {
            self.top_not_operands.insert(x.id);
        }
        self.w("NOT ");
        let constant = self.constant_condition(x).is_some() && !self.is_json_value_in_empty_list(x);
        if ast::is_complex_operator(x) && !constant && !self.is_dyn_membership_call(x) {
            self.w("(");
            self.mark_whole(x);
            self.visit_predicate(x)?;
            self.w(")");
            return Ok(());
        }
        self.visit_predicate(x)
    }

    // ---- Comparisons ----

    /// A comparison or `in`; with `negated`, its negation written with the
    /// inverse operator.
    fn relation(&mut self, e: &IdedExpr, negated: bool) -> R {
        self.value_depth += 1;
        let result = self.relation_operands(e, negated);
        self.value_depth -= 1;
        result
    }

    fn relation_operands(&mut self, e: &IdedExpr, negated: bool) -> R {
        let Some((f, None, [lhs, rhs])) = ast::call(e) else {
            return Err(Error::UnsupportedExpression("malformed comparison".into()));
        };
        let whole = self.whole.contains(&e.id);
        let top = !negated && self.is_top(e);
        self.relation_operands.insert(lhs.id);
        self.relation_operands.insert(rhs.id);

        if f == op::IN {
            // Each operand's chain, and a computed index in it, is checked
            // against the depth limit from where it stands, one below the
            // `in`: the membership forms write the operands without visiting
            // each level.
            self.deeper(|c| {
                c.check_chain_depth(lhs)?;
                c.check_chain_depth(rhs)
            })?;
            // A duration in a list is a duration outside timestamp
            // arithmetic (SPEC.md, "Durations outside timestamp arithmetic").
            if !self.d.supports_duration_values()
                && (self.is_duration_value(lhs)
                    || ast::list(rhs).is_some_and(|l| l.iter().any(|x| self.is_duration_value(x))))
            {
                return Err(self.duration_value_error());
            }
            if self.is_json_text_access(lhs) && !top {
                // x in list is false for a JSON null x.
                return self.write_json_null_guarded(
                    lhs,
                    false,
                    None,
                    op::IN,
                    &mut |c: &mut Converter| c.relation_in(lhs, rhs, negated, whole, top),
                );
            }
            return self.relation_in(lhs, rhs, negated, whole, top);
        }
        let mut f = f;
        if negated {
            f = inverse_relation(f).ok_or_else(|| {
                Error::UnsupportedExpression(format!("unsupported comparison operator {f}"))
            })?;
        }

        // A duration compared with anything has no value that compares by
        // length on MySQL, SQLite and OpenSearch (SPEC.md, "Durations outside
        // timestamp arithmetic").
        if is_comparison(f)
            && !self.d.supports_duration_values()
            && (self.is_duration_value(lhs) || self.is_duration_value(rhs))
        {
            return Err(self.duration_value_error());
        }

        // A comparison of two timestamps on SQLite compares the julianday()
        // of each side (SPEC.md, "Timestamp comparisons on SQLite").
        if is_comparison(f)
            && self.d.compares_timestamps_by_julian_day()
            && !ast::is_null_literal(lhs)
            && !ast::is_null_literal(rhs)
            && (self.is_timestamp_expression(lhs) || self.is_timestamp_expression(rhs))
        {
            self.julian_operands.insert(lhs.id);
            self.julian_operands.insert(rhs.id);
        }

        // An element of a JSON list whose type says nothing of it, compared
        // with a literal: made where its JSON type is the literal's.
        if is_comparison(f) && self.write_dyn_element_comparison(e, negated, f, lhs, rhs)? {
            return Ok(());
        }

        if f == op::EQUALS || f == op::NOT_EQUALS {
            let is_not = f == op::NOT_EQUALS;
            // Two columns, where the dialect has no form for them (SPEC.md,
            // "NULL columns").
            if !self.d.supports_two_column_equality()
                && self.is_null_column(lhs)
                && self.is_null_column(rhs)
            {
                return Err(Error::UnsupportedDialectFeature(format!(
                    "{} has no form for == or != of two columns that may be missing",
                    self.d.display_name()
                )));
            }
            // NULL comparisons.
            for (operand, other) in [(lhs, rhs), (rhs, lhs)] {
                if ast::is_null_literal(other) {
                    self.write_comparison_operand(operand, other, whole, Some(f), false)?;
                    self.w(if is_not { " IS NOT NULL" } else { " IS NULL" });
                    return Ok(());
                }
            }
            // Boolean comparisons.
            for (operand, other) in [(lhs, rhs), (rhs, lhs)] {
                let Some(value) = ast::bool_literal(other) else {
                    continue;
                };
                let d = self.d;
                if self.is_condition_expression(operand) && (is_not || !top) {
                    // A condition that is not a column is NULL only where CEL
                    // fails, and so must the comparison be (SPEC.md,
                    // "Comparisons with true and false").
                    self.mark_whole(operand);
                    return d.write_condition_bool_comparison(
                        self,
                        &mut |c: &mut Converter| {
                            c.write_comparison_operand(operand, other, true, None, false)
                        },
                        value,
                        is_not,
                    );
                }
                return d.write_bool_comparison(
                    self,
                    &mut |c: &mut Converter| {
                        c.write_comparison_operand(operand, other, whole, Some(f), false)
                    },
                    value,
                    is_not,
                );
            }
            // Two values that can be null, one of them a dyn value: the nulls
            // are compared before the values, wherever the comparison is
            // (SPEC.md, "Missing keys and JSON null", "Two values that can be
            // null").
            if self.two_values_can_be_null(lhs, rhs) {
                return self.write_two_values_comparison(f, lhs, rhs);
            }
            // On Spark, an element compared with anything: != everywhere, ==
            // in a lambda in null-safe scope, null-safe and NULL where the
            // other operand fails in CEL (SPEC.md, "Comprehensions on Spark").
            if let Some(other) = self.lambda_element_other(lhs, rhs) {
                if is_not || self.in_null_safe_scope() {
                    return self.write_element_comparison(f, lhs, rhs, other, whole);
                }
            }
            // A column whose NULL is CEL's null compared with a literal or
            // another column: != everywhere, == below the top, and == of two
            // columns or elements at the top too, null-safe (SPEC.md, "NULL
            // columns").
            if self.null_safe_operands(lhs, rhs) {
                let d = self.d;
                let mut write_lhs =
                    |c: &mut Converter| c.write_comparison_operand(lhs, rhs, whole, Some(f), false);
                let mut write_rhs =
                    |c: &mut Converter| c.write_comparison_operand(rhs, lhs, false, Some(f), true);
                if is_not {
                    return d.write_null_safe_ne(self, &mut write_lhs, &mut write_rhs);
                }
                let below = if d.null_safe_eq_in_case_condition_only() {
                    self.case_conditions.contains(&e.id)
                } else {
                    !top || (self.is_null_column(lhs) && self.is_null_column(rhs))
                };
                if below {
                    return d.write_null_safe_eq(self, &mut write_lhs, &mut write_rhs);
                }
            }
        }

        let sql_op = sql_comparison(f)
            .ok_or_else(|| Error::UnsupportedExpression(format!("unsupported operator {f}")))?;
        // == of a dyn JSON value below the top, and its != everywhere, test
        // for JSON null first (SPEC.md, "Missing keys and JSON null").
        if let Some(dyn_value) = self.json_null_operand(lhs, rhs) {
            if f == op::EQUALS || f == op::NOT_EQUALS {
                let is_ne = f == op::NOT_EQUALS;
                if is_ne || !top {
                    let other = if std::ptr::eq(dyn_value, lhs) {
                        (rhs, true)
                    } else {
                        (lhs, false)
                    };
                    return self.write_json_null_guarded(
                        dyn_value,
                        is_ne,
                        self.may_fail(other.0).then_some(other),
                        f,
                        &mut |c: &mut Converter| c.write_comparison(f, lhs, rhs, sql_op, false),
                    );
                }
            }
        }
        // So does an element of a JSON list whose type says nothing of its
        // elements, compared with a value that is not one.
        if f == op::EQUALS || f == op::NOT_EQUALS {
            let is_ne = f == op::NOT_EQUALS;
            let element = match (
                self.is_untyped_json_list_index(lhs),
                self.is_untyped_json_list_index(rhs),
            ) {
                (true, false) => Some(lhs),
                (false, true) => Some(rhs),
                _ => None,
            };
            if let Some(element) = element.filter(|_| is_ne || !top) {
                let other = if std::ptr::eq(element, lhs) {
                    (rhs, true)
                } else {
                    (lhs, false)
                };
                return self.write_json_index_null_guarded(
                    element,
                    is_ne,
                    self.may_fail(other.0).then_some(other),
                    f,
                    &mut |c: &mut Converter| c.write_comparison(f, lhs, rhs, sql_op, false),
                );
            }
        }
        self.write_comparison(f, lhs, rhs, sql_op, whole)
    }

    /// `r == 1`, `r > 3`, `r == true`, `r == "x"` and `r == null` of an
    /// element of a comprehension over a JSON list whose type says nothing
    /// of its elements, bound as JSON: the comparison is made where the
    /// element's JSON type is the literal's, `CASE WHEN <type> THEN <cmp>
    /// ELSE FALSE END` for `==`, `ELSE TRUE` for `!=` and no `ELSE` for an
    /// ordering, and `r == null` is its JSON-null test (SPEC.md, "JSON key
    /// chains", "Loop elements compared with a value"). False, with nothing
    /// written, for any other comparison.
    fn write_dyn_element_comparison(
        &mut self,
        e: &IdedExpr,
        negated: bool,
        f: &str,
        lhs: &IdedExpr,
        rhs: &IdedExpr,
    ) -> Result<bool, Error> {
        // An index into such an element compared with a number:
        // the comparison is made where the JSON type there is the
        // literal's, and is FALSE elsewhere, never a cast error.
        if let Some(done) = self.write_dyn_element_index_comparison(e, negated, f, lhs, rhs)? {
            return Ok(done);
        }
        let is_element = |e: &IdedExpr| {
            ast::ident(e)
                .filter(|v| self.dyn_element_vars.contains(*v) && self.is_comprehension_var(v))
                .map(str::to_string)
        };
        let (var, other, var_left) = match (is_element(lhs), is_element(rhs)) {
            (Some(v), None) => (v, rhs, true),
            (None, Some(v)) => (v, lhs, false),
            _ => return Ok(false),
        };
        let Some(literal) = ast::literal(other) else {
            return Ok(false);
        };
        let kind = match literal {
            LiteralValue::Int(_) | LiteralValue::UInt(_) | LiteralValue::Double(_) => {
                Some(JsonKind::Number)
            }
            LiteralValue::String(_) => Some(JsonKind::String),
            LiteralValue::Boolean(_) => Some(JsonKind::Bool),
            LiteralValue::Null => None,
            _ => return Ok(false),
        };
        let is_jsonb = self.json_element_vars.get(&var).copied().unwrap_or(true);
        let is_ne = f == op::NOT_EQUALS;
        let ordering = !(is_ne || f == op::EQUALS);
        // With the element on the right, an ordering is turned around.
        let f = if var_left {
            f
        } else {
            match f {
                op::LESS => op::GREATER,
                op::LESS_EQUALS => op::GREATER_EQUALS,
                op::GREATER => op::LESS,
                op::GREATER_EQUALS => op::LESS_EQUALS,
                other => other,
            }
        };
        let sql_op = sql_comparison(f).expect("a comparison");
        let d = self.d;
        // NULL for an ordering with a value of another type, where CEL
        // fails: a predicate that can fail.
        self.failure_tests += 1;
        let Some(kind) = kind else {
            if ordering {
                return Err(Error::UnsupportedExpression(
                    "an ordering comparison with null".into(),
                ));
            }
            if is_ne {
                self.w("NOT (");
            }
            d.write_json_element_null_test(self, &var, is_jsonb)?;
            if is_ne {
                self.w(")");
            }
            return Ok(true);
        };
        self.deeper(|c| {
            c.w("CASE WHEN ");
            d.write_json_element_kind_test(c, &var, is_jsonb, kind)?;
            c.w(" THEN ");
            if let Some(value) = ast::bool_literal(other) {
                d.write_json_element_bool_comparison(c, &var, sql_op, value)?;
            } else {
                d.write_json_element_kind_value(c, &var, kind)?;
                c.w(&format!(" {sql_op} "));
                c.visit(other)?;
            }
            if !ordering {
                c.w(if is_ne { " ELSE TRUE" } else { " ELSE FALSE" });
            }
            c.w(" END");
            Ok(())
        })?;
        Ok(true)
    }

    /// For [`Converter::write_dyn_element_comparison`]: `x[i] <op> literal`
    /// where `x` is the element of a comprehension over an untyped JSON list
    /// and the literal a number: `CASE WHEN <JSON type at x[i]>
    /// THEN <comparison> ELSE FALSE END` (`ELSE TRUE` for `!=`, none for an
    /// ordering). `None` where it does not apply.
    fn write_dyn_element_index_comparison(
        &mut self,
        e: &IdedExpr,
        negated: bool,
        f: &str,
        lhs: &IdedExpr,
        rhs: &IdedExpr,
    ) -> Result<Option<bool>, Error> {
        let is_index = |c: &Self, e: &IdedExpr| {
            ast::binary(e, op::INDEX).is_some_and(|(obj, index)| {
                ast::ident(obj).is_some_and(|var| {
                    ast::string_literal(index).is_none()
                        && c.dyn_element_vars.contains(var)
                        && c.is_comprehension_var(var)
                        && !c.dyn_index_guarded.contains(&e.id)
                })
            })
        };
        let (indexed, other) = match (is_index(self, lhs), is_index(self, rhs)) {
            (true, false) => (lhs, rhs),
            (false, true) => (rhs, lhs),
            _ => return Ok(None),
        };
        let kind = match ast::literal(other) {
            Some(LiteralValue::Int(_) | LiteralValue::UInt(_) | LiteralValue::Double(_)) => {
                JsonKind::Number
            }
            _ => return Ok(None),
        };
        let d = self.d;
        let Some(type_test) = d.json_kind_type_test(kind) else {
            return Ok(None);
        };
        let Some((root_node, parts, root_is_column, is_jsonb)) = self.json_element_path(indexed)
        else {
            return Ok(None);
        };
        if crate::path::reads_nothing(&parts) {
            return Ok(None);
        }
        self.check_chain_steps(parts.len())?;
        self.validate_steps(&parts)?;
        let (base, keys) = self.json_path_base(root_node, &parts, root_is_column);
        let var = ast::ident(root_node).unwrap_or_default().to_string();
        let ordering = !(f == op::NOT_EQUALS || f == op::EQUALS);
        // Under `negated` the comparison is written with the inverse
        // operator.
        let is_ne = (f == op::NOT_EQUALS) != negated;
        self.failure_tests += 1;
        self.dyn_index_guarded.insert(indexed.id);
        let saved = std::mem::replace(&mut self.root_jsonb, is_jsonb);
        let result = self.deeper(|c| {
            c.w("CASE WHEN ");
            // SQLite reads a string element as its text, which json_type
            // would parse: the element is tested to be an array first.
            let array_test = d.json_element_index_needs_array_test();
            if array_test {
                c.w("CASE WHEN ");
                d.write_json_element_kind_test(c, &var, is_jsonb, JsonKind::Array)?;
                c.w(" THEN ");
            }
            d.write_json_type_of(
                c,
                is_jsonb,
                &mut |c: &mut Converter| c.write_json_base(&base),
                &keys,
                &mut |c: &mut Converter| c.write_json_read(&base, &keys, true, is_jsonb),
            )?;
            if array_test {
                c.w(" END");
            }
            c.w(type_test);
            c.w(" THEN ");
            c.relation_operands(e, negated)?;
            if !ordering {
                c.w(if is_ne { " ELSE TRUE" } else { " ELSE FALSE" });
            }
            c.w(" END");
            Ok(())
        });
        self.root_jsonb = saved;
        self.dyn_index_guarded.remove(&indexed.id);
        result?;
        Ok(Some(true))
    }

    fn relation_in(
        &mut self,
        lhs: &IdedExpr,
        rhs: &IdedExpr,
        negated: bool,
        whole: bool,
        top: bool,
    ) -> R {
        // The value sought may name a column of `json_each`'s names; the
        // list read is the argument of `json_each` on SQLite.
        self.with_json_each_arg(rhs, |c| {
            if negated {
                c.write_negated_in(lhs, rhs)
            } else {
                c.visit_in(lhs, rhs, whole, top)
            }
        })
    }

    /// `lhs <=> rhs` or `NOT (lhs <=> rhs)` of an element and `other`, the
    /// other operand: `CASE WHEN F(other) THEN ... END` where `other` has a
    /// failure test (SPEC.md, "Comprehensions on Spark", "The other
    /// operand").
    fn write_element_comparison(
        &mut self,
        f: &str,
        lhs: &IdedExpr,
        rhs: &IdedExpr,
        other: &IdedExpr,
        whole: bool,
    ) -> R {
        let d = self.d;
        let tested = self.has_failure_test(other);
        if tested {
            self.w("CASE WHEN ");
            let (elem, right) = if std::ptr::eq(other, rhs) {
                (lhs, true)
            } else {
                (rhs, false)
            };
            self.write_failure_test(other, &mut |c: &mut Converter| {
                c.write_comparison_operand(other, elem, false, Some(f), right)
            })?;
            self.w(" THEN ");
        }
        let mut write_lhs = |c: &mut Converter| {
            c.write_comparison_operand(lhs, rhs, whole && !tested, Some(f), false)
        };
        let mut write_rhs =
            |c: &mut Converter| c.write_comparison_operand(rhs, lhs, false, Some(f), true);
        if f == op::NOT_EQUALS {
            d.write_null_safe_ne(self, &mut write_lhs, &mut write_rhs)?;
        } else {
            d.write_null_safe_eq(self, &mut write_lhs, &mut write_rhs)?;
        }
        if tested {
            self.w(" END");
        }
        Ok(())
    }

    /// Whether `e`, compared with an element, has a failure test: it is not
    /// a literal, an identifier (a column, a variable or an element) or a
    /// field of a row-typed variable. A conditional always has one.
    fn has_failure_test(&self, e: &IdedExpr) -> bool {
        if ast::literal(e).is_some() || ast::ident(e).is_some() {
            return false;
        }
        if let Some((obj, _)) = ast::select(e) {
            if ast::has_test(e).is_some() {
                return true;
            }
            return match ast::ident(obj) {
                // A field of an element fails on a null element: a JSON
                // object, or a row of a list of rows.
                Some(var) if self.is_comprehension_var(var) => true,
                Some(table) => {
                    self.is_json_variable_root(Some(table)) || self.schema(table).is_none()
                }
                None => true,
            };
        }
        true
    }

    /// The element whose field `e` is, where `e` is a field of an element
    /// that is a row (not a JSON object): `r` of `r.name` over a list of
    /// rows.
    fn row_element_of_field<'e>(&self, e: &'e IdedExpr) -> Option<&'e IdedExpr> {
        let (obj, _) = ast::select(e)?;
        if ast::has_test(e).is_some() {
            return None;
        }
        let var = ast::ident(obj)?;
        (self.is_comprehension_var(var) && !self.json_element_vars.contains_key(var)).then_some(obj)
    }

    /// Writes `F(e)` of an `e` that has a failure test, `e` written by
    /// `write_e` as in the comparison: `e IS NOT NULL`, or for a conditional
    /// `c IS NOT NULL` when neither branch has a test, and otherwise `CASE c
    /// WHEN TRUE THEN F(a) WHEN FALSE THEN F(b) END`, `TRUE` for a branch
    /// that has none. The conditional counts one level toward the depth
    /// limit, as visiting it would.
    fn write_failure_test(&mut self, e: &IdedExpr, write_e: F) -> R {
        self.failure_tests += 1;
        // A field of an element that is a row: the row is tested. CEL fails
        // on a field of a null row, and a NULL field of a row that is present
        // is CEL's null (SPEC.md, "Comprehensions on Spark").
        if let Some(row) = self.row_element_of_field(e) {
            self.visit(row)?;
            self.w(" IS NOT NULL");
            return Ok(());
        }
        let Some((op::CONDITIONAL, None, [cond, a, b])) = ast::call(e) else {
            write_e(self)?;
            self.w(" IS NOT NULL");
            return Ok(());
        };
        self.deeper(|c| {
            let (a_test, b_test) = (c.has_failure_test(a), c.has_failure_test(b));
            if !a_test && !b_test {
                // An operator binds more loosely than IS NOT NULL, `!` too.
                let parens =
                    matches!(ast::call(cond), Some((g, None, _)) if ast::precedence(g) > 0);
                if parens {
                    c.w("(");
                    c.mark_whole(cond);
                }
                c.visit_predicate(cond)?;
                if parens {
                    c.w(")");
                }
                c.w(" IS NOT NULL");
                return Ok(());
            }
            c.case_conditions.insert(cond.id);
            c.w("CASE ");
            c.visit_predicate(cond)?;
            for (when, branch, test) in [
                (" WHEN TRUE THEN ", a, a_test),
                (" WHEN FALSE THEN ", b, b_test),
            ] {
                c.w(when);
                if test {
                    c.write_failure_test(branch, &mut |c: &mut Converter| {
                        c.visit_maybe_nested(op::EQUALS, branch, false)
                    })?;
                } else {
                    c.w("TRUE");
                }
            }
            c.w(" END");
            Ok(())
        })
    }

    fn duration_value_error(&self) -> Error {
        Error::UnsupportedDialectFeature(format!(
            "a duration outside timestamp arithmetic is not supported: {} has no interval value that compares by length",
            self.d.display_name()
        ))
    }

    /// `CASE WHEN <value is JSON null> THEN <if_null> ELSE <comparison> END`,
    /// with `AND e IS NOT NULL` in the condition where the other operand `e`
    /// may fail (`other`: `e`, and whether it is the right operand of `f`).
    fn write_json_null_guarded(
        &mut self,
        value: &IdedExpr,
        if_null: bool,
        other: Option<(&IdedExpr, bool)>,
        f: &str,
        comparison: F,
    ) -> R {
        self.w("CASE WHEN ");
        self.write_json_value_null_test(value)?;
        self.write_present_test(value, other, f)?;
        self.w(if if_null {
            " THEN TRUE ELSE "
        } else {
            " THEN FALSE ELSE "
        });
        comparison(self)?;
        self.w(" END");
        Ok(())
    }

    /// The JSON-null test of `value`, a `dyn` JSON value read by a path.
    fn write_json_value_null_test(&mut self, value: &IdedExpr) -> R {
        let (base, keys, is_jsonb) = self.json_value_path(value);
        let d = self.d;
        d.write_json_null_test(
            self,
            &mut |c: &mut Converter| c.write_json_base(&base),
            &keys,
            is_jsonb,
        )
    }

    /// ` AND e IS NOT NULL` of the other operand `e` of a `dyn` value, where
    /// it may fail: the JSON-null branch is taken only where `e` is present
    /// (SPEC.md, "Missing keys and JSON null", "Beside an operand that may
    /// fail").
    pub(super) fn write_present_test(
        &mut self,
        value: &IdedExpr,
        other: Option<(&IdedExpr, bool)>,
        f: &str,
    ) -> R {
        let Some((e, right)) = other else {
            return Ok(());
        };
        // NULL where `e` is missing: a predicate that can fail (SPEC.md,
        // "Comprehensions on Spark").
        self.failure_tests += 1;
        self.w(" AND ");
        self.write_comparison_operand(e, value, false, Some(f), right)?;
        self.w(" IS NOT NULL");
        Ok(())
    }

    /// Whether `e` is a `dyn` value, which may be JSON null or missing: a
    /// field of a JSON value, or an element of a JSON list whose type says
    /// nothing of its elements, read by an index.
    pub(super) fn is_dyn_value(&self, e: &IdedExpr) -> bool {
        self.is_json_text_access(e) || self.is_untyped_json_list_index(e)
    }

    /// Whether `lhs` and `rhs` are both values that can be null, a `dyn`
    /// value or a column (SPEC.md, "NULL columns"), and one of them is a
    /// `dyn` value.
    fn two_values_can_be_null(&self, lhs: &IdedExpr, rhs: &IdedExpr) -> bool {
        let (l_dyn, r_dyn) = (self.is_dyn_value(lhs), self.is_dyn_value(rhs));
        (l_dyn && (r_dyn || self.is_null_column(rhs))) || (r_dyn && self.is_null_column(lhs))
    }

    /// Whether `e`, compared with a `dyn` value, may fail but is never null
    /// in CEL: anything but a literal, a list or map literal, a column or a
    /// `dyn` value (a value of a `map<K,V>` variable, arithmetic, a call, an
    /// index). Its SQL is NULL only where CEL fails.
    fn may_fail(&self, e: &IdedExpr) -> bool {
        ast::literal(e).is_none()
            && ast::list(e).is_none()
            && !matches!(e.expr, Expr::Map(_) | Expr::Struct(_))
            && !self.is_null_column(e)
            && !self.is_dyn_value(e)
    }

    /// The null test of a value that can be null: the JSON-null test of a
    /// `dyn` value, TRUE for JSON null, FALSE for another value and NULL for
    /// a missing key; `c IS NULL` of a column.
    fn write_value_null_test(&mut self, e: &IdedExpr, f: &str, right: bool, other: &IdedExpr) -> R {
        if self.is_untyped_json_list_index(e) || self.is_json_text_access(e) {
            let saved = std::mem::replace(&mut self.two_values_null_test, true);
            let result = if self.is_untyped_json_list_index(e) {
                self.write_json_index_null_test_of(e)
            } else {
                self.write_json_value_null_test(e)
            };
            self.two_values_null_test = saved;
            return result;
        }
        self.write_comparison_operand(e, other, false, Some(f), right)?;
        self.w(" IS NULL");
        Ok(())
    }

    /// `a == b` of two values that can be null, one a `dyn` value: `CASE
    /// WHEN Na OR Nb THEN Na AND Nb ELSE a = b END`, and for `!=` `CASE WHEN
    /// Na OR Nb THEN NOT (Na AND Nb) ELSE a != b END`, the `ELSE` with the
    /// plain operators (SPEC.md, "Missing keys and JSON null", "Two values
    /// that can be null"). Each null test is written twice.
    fn write_two_values_comparison(&mut self, f: &str, lhs: &IdedExpr, rhs: &IdedExpr) -> R {
        let sql_op = sql_comparison(f)
            .ok_or_else(|| Error::UnsupportedExpression(format!("unsupported operator {f}")))?;
        let is_ne = f == op::NOT_EQUALS;
        // NULL where a `dyn` value is missing: a predicate that can fail
        // (SPEC.md, "Comprehensions on Spark").
        self.failure_tests += 1;
        self.deeper(|c| {
            c.w("CASE WHEN ");
            c.write_value_null_test(lhs, f, false, rhs)?;
            c.w(" OR ");
            c.write_value_null_test(rhs, f, true, lhs)?;
            c.w(if is_ne { " THEN NOT (" } else { " THEN " });
            c.write_value_null_test(lhs, f, false, rhs)?;
            c.w(" AND ");
            c.write_value_null_test(rhs, f, true, lhs)?;
            c.w(if is_ne { ") ELSE " } else { " ELSE " });
            c.write_comparison(f, lhs, rhs, sql_op, false)?;
            c.w(" END");
            Ok(())
        })
    }

    /// `lhs <sql_op> rhs`. A JSON value read as text compared with a number
    /// is a JSON number (SPEC.md, "JSON numbers").
    fn write_comparison(
        &mut self,
        f: &str,
        lhs: &IdedExpr,
        rhs: &IdedExpr,
        sql_op: &str,
        whole: bool,
    ) -> R {
        // So is an element of a JSON list whose type says nothing of its
        // elements ("JSON lists", "An element compared with a value").
        let lhs_number = (self.is_json_text_access(lhs) || self.is_untyped_json_list_index(lhs))
            && self.says_number(rhs);
        let rhs_number = (self.is_json_text_access(rhs) || self.is_untyped_json_list_index(rhs))
            && self.says_number(lhs);
        if lhs_number {
            self.write_as_json_number(lhs)?;
        } else {
            self.write_comparison_operand(lhs, rhs, whole, Some(f), false)?;
        }
        self.w(" ");
        self.w(sql_op);
        self.w(" ");
        if rhs_number {
            self.write_as_json_number(rhs)
        } else {
            self.write_comparison_operand(rhs, lhs, false, Some(f), true)
        }
    }

    /// One operand of a comparison whose other operand is `other`; in
    /// parentheses where it binds more loosely than `op`. A one-step JSON
    /// access is parenthesized where the dialect needs it unless `bare_json`.
    /// An operand of a comparison of two timestamps on SQLite is its
    /// julianday() (`write_julian_day_operand`).
    fn write_comparison_operand(
        &mut self,
        e: &IdedExpr,
        other: &IdedExpr,
        bare_json: bool,
        op: Option<&str>,
        right: bool,
    ) -> R {
        if self.julian_operands.contains(&e.id) {
            return self.write_julian_day_operand(e);
        }
        if let Some(op) = op {
            // NOT as an operand of a comparison is parenthesized: `a = NOT b`
            // is a syntax error on MySQL and Spark (SPEC.md, "Operator
            // precedence"), and OpenSearch's `b = false` needs them too.
            if ast::operand_needs_parens(op, e, right)
                || (is_comparison(op) && ast::unary(e, op::LOGICAL_NOT).is_some())
            {
                self.w("(");
                self.mark_whole(e);
                self.visit_comparison_operand(e, other)?;
                self.w(")");
                return Ok(());
            }
        }
        self.write_json_safe_operand(
            e,
            &mut |c: &mut Converter| c.visit_comparison_operand(e, other),
            bare_json,
        )
    }

    /// Writes the operand `e` with `write`, in parentheses where the dialect
    /// needs a one-step JSON access to be (DuckDB), unless `bare_json`.
    fn write_json_safe_operand(&mut self, e: &IdedExpr, write: F, bare_json: bool) -> R {
        // An index into a loop element is parenthesized wherever it is, as
        // a chain is (SPEC.md, "JSON key chains", "Loop elements compared
        // with a value").
        let bare_json = bare_json
            && !matches!(ast::binary(e, op::INDEX),
                Some((obj, _)) if ast::ident(obj).is_some_and(|v| self.dyn_element_vars.contains(v)));
        if !bare_json
            && self.d.json_comparison_operand_needs_parentheses()
            && self.json_access_steps(e) == 1
        {
            self.w("(");
            write(self)?;
            self.w(")");
            return Ok(());
        }
        write(self)
    }

    /// A bytes literal compared with anything but a bytes literal is written
    /// untyped: the other operand types it.
    fn visit_comparison_operand(&mut self, e: &IdedExpr, other: &IdedExpr) -> R {
        // The element of a comprehension over a JSON list, bound as JSON
        // for a field or membership read elsewhere in the body, compared as
        // a scalar: its text, not its JSON.
        if let Some(var) = ast::ident(e).filter(|v| self.json_element_vars.contains_key(*v)) {
            let d = self.d;
            let mut written = false;
            self.deeper(|c| {
                written = d.write_json_element_as_text(c, var);
                Ok(())
            })?;
            if written {
                return Ok(());
            }
        }
        if let Some(l @ LiteralValue::Bytes(_)) = ast::literal(e) {
            if !ast::is_bytes_literal(other) {
                return self.deeper(|c| c.literal(l, false));
            }
        }
        self.visit(e)
    }

    // ---- Membership ----

    /// `x in [1, 2]`, `x in list_column`, `x in t.json_array`.
    fn visit_in(&mut self, lhs: &IdedExpr, rhs: &IdedExpr, _whole: bool, top: bool) -> R {
        let d = self.d;
        let rhs = self.skip_empty_concat_checked(rhs)?;
        self.check_folded_names(rhs)?;
        // x in [] is false whatever x is (SPEC.md, "Empty lists"); a JSON
        // value that may be missing is not, below the top.
        if ast::is_empty_list(rhs) {
            if !top && self.is_json_value(lhs) {
                self.w("CASE WHEN ");
                self.write_comparison_operand(lhs, rhs, false, Some(op::IN), false)?;
                self.w(" IS NOT NULL THEN FALSE END");
                return Ok(());
            }
            self.w("FALSE");
            return Ok(());
        }
        let is_list_literal = ast::list(rhs).is_some();
        if !is_list_literal && self.visit_in_dyn_json(lhs, rhs, top)? {
            return Ok(());
        }
        if !is_list_literal && self.visit_in_json_array(lhs, rhs, top)? {
            return Ok(());
        }
        let mut write_elem =
            |c: &mut Converter| c.write_comparison_operand(lhs, rhs, false, Some(op::IN), false);
        // A column in a literal list below the top: CEL's null in [...] is
        // false (SPEC.md, "NULL columns").
        if !top
            && is_list_literal
            && self.is_null_column(lhs)
            && !d.literal_list_membership_is_null_safe()
        {
            self.w("CASE WHEN ");
            self.write_comparison_operand(lhs, rhs, false, Some(op::IN), false)?;
            self.w(" IS NULL THEN FALSE ELSE ");
            d.write_array_membership(self, &mut write_elem, &mut |c: &mut Converter| c.visit(rhs))?;
            self.w(" END");
            return Ok(());
        }
        // Membership in a concatenation below the top, where the dialect's
        // form is false for a NULL list (DuckDB's = ANY, BigQuery's IN
        // UNNEST): guarded by its NULL test.
        let concat_guard = !top
            && d.concat_membership_needs_guard()
            && ast::binary(rhs, op::ADD).is_some()
            && self.is_array_expression(rhs)
            && self.has_list_null_test(rhs);
        if concat_guard {
            // A native list column has no test where the dialect stores no
            // NULL list (BigQuery): there only the conditions are tested.
            self.w("CASE WHEN ");
            self.write_list_null_test(rhs)?;
            self.w(" THEN ");
            d.write_array_membership(self, &mut write_elem, &mut |c: &mut Converter| c.visit(rhs))?;
            self.w(" END");
            return Ok(());
        }
        // Membership in a native list column below the top, where the
        // dialect's form is false for a NULL list (SPEC.md, "NULL list
        // columns").
        if !top && d.list_column_membership_needs_guard() && self.is_native_list_column(rhs) {
            self.w("CASE WHEN ");
            self.visit(rhs)?;
            self.w(" IS NOT NULL THEN ");
            d.write_array_membership(self, &mut write_elem, &mut |c: &mut Converter| c.visit(rhs))?;
            self.w(" END");
            return Ok(());
        }
        if self.is_json_value(lhs) {
            d.write_json_value_membership(self, &mut write_elem, &mut |c: &mut Converter| {
                c.visit_membership_list(rhs)
            })
        } else {
            d.write_array_membership(self, &mut write_elem, &mut |c: &mut Converter| {
                c.visit_membership_list(rhs)
            })
        }
    }

    /// The list of a membership test; a conditional is in parentheses, as
    /// any `CASE` the list function takes (SPEC.md, "Limits":
    /// `'unique' = ANY((CASE ... END))`).
    fn visit_membership_list(&mut self, rhs: &IdedExpr) -> R {
        if ast::func_name(rhs) == Some(op::CONDITIONAL) {
            if !self.d.supports_membership_in_conditional() {
                return Err(Error::UnsupportedDialectFeature(format!(
                    "membership in a conditional of lists is not supported by {}",
                    self.d.display_name()
                )));
            }
            self.w("(");
            self.visit(rhs)?;
            self.w(")");
            return Ok(());
        }
        self.visit(rhs)
    }

    // ---- Arithmetic ----

    fn addition(&mut self, e: &IdedExpr, f: &str, lhs: &IdedExpr, rhs: &IdedExpr) -> R {
        let d = self.d;
        if f == op::ADD {
            // Timestamps and durations first: a timestamp("...") holds a
            // string literal.
            if self.is_timestamp_or_duration_context(lhs, rhs) {
                if let Some((value, _, duration)) = self.timestamp_move_of(f, lhs, rhs) {
                    return self.write_temporal_arithmetic("+", value, duration);
                }
                return if self.is_duration_expression(lhs) && !self.is_duration_expression(rhs) {
                    self.write_temporal_arithmetic("+", rhs, lhs)
                } else {
                    self.write_temporal_arithmetic("+", lhs, rhs)
                };
            }
            // Lists, before strings: a list literal may hold strings. An
            // empty literal operand is left out (SPEC.md, "NULL lists in a
            // concatenation").
            if self.is_array_expression(lhs) || self.is_array_expression(rhs) {
                let kept = self.skip_empty_concat_checked(e)?;
                if kept.id != e.id {
                    return self.visit(kept);
                }
                return self.write_list_concatenation(e, lhs, rhs);
            }
            if self.may_give_string(lhs, &mut Vec::new())
                || self.may_give_string(rhs, &mut Vec::new())
            {
                self.concat_operands.insert(lhs.id);
                self.concat_operands.insert(rhs.id);
                return d.write_string_concat(
                    self,
                    &mut |c: &mut Converter| {
                        if ast::operand_needs_parens(f, lhs, false) {
                            return c.visit_maybe_nested(f, lhs, false);
                        }
                        c.write_json_safe_operand(lhs, &mut |c: &mut Converter| c.visit(lhs), false)
                    },
                    &mut |c: &mut Converter| c.write_concat_right_operand(f, rhs),
                );
            }
            self.visit_arith_operand(f, lhs, false, false, Some(rhs))?;
            self.w(" + ");
            return self.visit_arith_operand(f, rhs, true, false, Some(lhs));
        }
        // The difference of two timestamps is a duration (SPEC.md, "Durations
        // outside timestamp arithmetic"), whatever either is: a shifted
        // timestamp, `created_at + duration("1h")`, is a timestamp, and in
        // parentheses on the right.
        if self.is_timestamp_expression(lhs) && self.is_timestamp_expression(rhs) {
            return d.write_timestamp_difference(
                self,
                &mut |c: &mut Converter| c.visit_maybe_nested(f, lhs, false),
                &mut |c: &mut Converter| c.visit_maybe_nested(f, rhs, true),
            );
        }
        if self.is_timestamp_or_duration_context(lhs, rhs) {
            return self.write_temporal_arithmetic("-", lhs, rhs);
        }
        self.visit_arith_operand(f, lhs, false, false, Some(rhs))?;
        self.w(" - ");
        self.visit_arith_operand(f, rhs, true, false, Some(lhs))
    }

    /// The right operand of string concatenation; a JSON access there is
    /// parenthesized where the dialect reads `a || j->>'k'` as `(a || j)->>'k'`.
    fn write_concat_right_operand(&mut self, f: &str, rhs: &IdedExpr) -> R {
        if ast::operand_needs_parens(f, rhs, true) {
            return self.visit_maybe_nested(f, rhs, true);
        }
        if self.d.json_concat_right_operand_needs_parentheses() && self.json_access_steps(rhs) > 0 {
            self.w("(");
            self.visit(rhs)?;
            self.w(")");
            return Ok(());
        }
        self.write_json_safe_operand(rhs, &mut |c: &mut Converter| c.visit(rhs), false)
    }

    /// Writes the operand `e` of `f`, in parentheses where it binds more
    /// loosely.
    fn visit_maybe_nested(&mut self, f: &str, e: &IdedExpr, right: bool) -> R {
        if ast::operand_needs_parens(f, e, right) {
            self.w("(");
            self.mark_whole(e);
            self.visit(e)?;
            self.w(")");
            return Ok(());
        }
        self.visit(e)
    }

    fn multiplication(&mut self, f: &str, lhs: &IdedExpr, rhs: &IdedExpr) -> R {
        // CEL has % of ints only, and no arithmetic between an int and a
        // double: one int operand makes / integer division (a double literal
        // on either side keeps /).
        let is_double = |e: &IdedExpr| matches!(ast::literal(e), Some(LiteralValue::Double(_)));
        if f == op::MODULO
            || (f == op::DIVIDE
                && !is_double(lhs)
                && !is_double(rhs)
                && (self.is_int_expression(lhs) || self.is_int_expression(rhs)))
        {
            return self.write_int_division(f, lhs, rhs);
        }
        self.visit_arith_operand(f, lhs, false, true, None)?;
        self.w(if f == op::MULTIPLY { " * " } else { " / " });
        self.visit_arith_operand(f, rhs, true, true, None)
    }

    /// CEL's `/` between ints, or `%`, in the dialect's form that truncates
    /// toward zero (SPEC.md, "Integer division"). A literal 0 divisor fails,
    /// as CEL does on every row; any other divisor but an int literal is
    /// `NULLIF(d, 0)`, NULL where CEL fails. A JSON int in either operand,
    /// through its arithmetic, is cast to the integer type.
    fn write_int_division(&mut self, f: &str, lhs: &IdedExpr, rhs: &IdedExpr) -> R {
        let divisor = int_literal_value(rhs);
        if divisor == Some(0) {
            let sym = if f == op::MODULO { "%" } else { "/" };
            return Err(Error::InvalidArguments(format!(
                "integer {sym} by the literal 0 always fails"
            )));
        }
        let d = self.d;
        let operator = if f == op::MODULO {
            d.modulo_operator()
        } else if self.has_json_uint(lhs) || self.has_json_uint(rhs) {
            d.json_uint_division_operator()?
        } else {
            d.int_division_operator()
        };
        let saved = (self.json_int_cast, self.int_division_operand);
        self.json_int_cast = true;
        self.int_division_operand = true;
        let result = (|| match operator {
            Some(operator) => {
                self.visit_arith_operand(f, lhs, false, true, None)?;
                self.w(" ");
                self.w(operator);
                self.w(" ");
                if divisor.is_some() {
                    self.visit_arith_operand(f, rhs, true, true, None)
                } else {
                    self.write_int_divisor(rhs)
                }
            }
            None => {
                self.w(if f == op::MODULO { "MOD(" } else { "DIV(" });
                self.write_division_argument(lhs)?;
                self.w(", ");
                if divisor.is_some() {
                    self.write_division_argument(rhs)?;
                } else {
                    self.write_int_divisor(rhs)?;
                }
                self.w(")");
                Ok(())
            }
        })();
        (self.json_int_cast, self.int_division_operand) = saved;
        result
    }

    /// Whether `e` is a JSON uint, or arithmetic with one: it keeps its exact
    /// type through `+`, `-` and `*` before a division (SPEC.md, "JSON
    /// uints", "Through arithmetic"). One level per operator, as visiting
    /// would count; the operands are few, so this stays linear in practice.
    fn has_json_uint(&self, e: &IdedExpr) -> bool {
        let mut stack = vec![e];
        while let Some(x) = stack.pop() {
            if self.is_json_uint_access(x) {
                return true;
            }
            match ast::call(x) {
                Some((op::ADD | op::SUBTRACT | op::MULTIPLY, None, [l, r])) => {
                    stack.push(l);
                    stack.push(r);
                }
                Some((op::NEGATE, None, [y])) => stack.push(y),
                _ => {}
            }
        }
        false
    }

    /// `NULLIF(d, 0)` of a divisor that is not an int literal.
    fn write_int_divisor(&mut self, divisor: &IdedExpr) -> R {
        self.w("NULLIF(");
        self.write_division_argument(divisor)?;
        self.w(", 0)");
        Ok(())
    }

    /// An operand of `/` or `%` written as a function argument (`DIV(a, b)`,
    /// `MOD(a, b)`, `NULLIF(d, 0)`): without parentheses of its own, a JSON
    /// value read as text made a number.
    fn write_division_argument(&mut self, e: &IdedExpr) -> R {
        if self.is_json_text_access(e) {
            return self.write_as_json_number(e);
        }
        self.visit(e)
    }

    /// Writes `e` with a JSON int in its arithmetic cast to the integer type.
    pub(super) fn visit_json_int_cast(&mut self, e: &IdedExpr) -> R {
        let saved = self.json_int_cast;
        self.json_int_cast = true;
        let result = self.visit(e);
        self.json_int_cast = saved;
        result
    }

    fn unary_minus(&mut self, x: &IdedExpr) -> R {
        let d = self.d;
        d.write_unary_minus(self, &mut |c: &mut Converter| {
            c.visit_arith_operand(op::NEGATE, x, false, true, None)
        })
    }

    /// An operand of `+ - * /` or unary minus (`f`). `tight` for `* /` and
    /// unary minus; `other` is the other operand of `+ -`.
    ///
    /// A JSON value read as text is a JSON number as an operand of `* /` or
    /// unary minus, and of `+ -` whose other operand says it is a number; it
    /// is parenthesized as an operand of `* /` and unary minus (SPEC.md,
    /// "JSON numbers"). A timestamp accessor of more than one term is
    /// parenthesized ("Timestamp accessors").
    fn visit_arith_operand(
        &mut self,
        f: &str,
        e: &IdedExpr,
        right: bool,
        tight: bool,
        other: Option<&IdedExpr>,
    ) -> R {
        if self.json_int_cast && self.d.json_int_is_one_term() && self.is_json_int_access(e) {
            // A cast is one term: CAST(x->>'k' AS BIGINT) / 2.
            return self.visit(e);
        }
        let as_number = (self.is_json_text_access(e) || self.is_untyped_json_list_index(e))
            && (tight || other.is_some_and(|o| self.says_number(o)));
        if as_number || self.is_json_number_access(e) {
            if tight {
                self.w("(");
            }
            if as_number {
                self.write_as_json_number(e)?;
            } else {
                self.visit(e)?;
            }
            if tight {
                self.w(")");
            }
            return Ok(());
        }
        if ast::unary(e, op::NEGATE).is_some() && self.unary_minus_is_compound() {
            self.w("(");
            self.visit(e)?;
            self.w(")");
            return Ok(());
        }
        if let Some((method, obj, args)) = ast::method(e) {
            if timestamps::accessor_part(method).is_some() {
                return self.deeper(|c| c.visit_timestamp_extract(obj, method, args, true));
            }
        }
        if ast::operand_needs_parens(f, e, right) {
            return self.visit_maybe_nested(f, e, right);
        }
        self.write_json_safe_operand(e, &mut |c: &mut Converter| c.visit(e), false)
    }

    // ---- Fields, indexes, identifiers ----

    fn member_dot(&mut self, e: &IdedExpr, obj: &IdedExpr, field: &str) -> R {
        let table = self.root_ident(obj);
        if self.is_json_variable_root(table) {
            return self.build_json_path(e);
        }
        if let Some(table) = table {
            if !self.is_comprehension_var(table) {
                // The column: the first key of the chain, through string
                // indexes too (`t["doc"].k`, `t.doc["k"].j`).
                let (chain_root, parts) = self.collect_json_chain(e);
                let first = if ast::ident(chain_root) == Some(table) && parts.len() >= 2 {
                    parts[0].name()
                } else {
                    first_field(obj, field)
                };
                self.validate_field_in_schema(table, first)?;
                if self.is_field_json(table, first) {
                    return self.build_json_path(e);
                }
            }
        }
        if ast::is_binary_or_ternary(obj) {
            self.w("(");
            self.visit(obj)?;
            self.w(")");
        } else {
            self.visit(obj)?;
        }
        self.w(".");
        self.d.validate_column_name(field)?;
        self.w(field);
        Ok(())
    }

    fn member_index(&mut self, e: &IdedExpr, obj: &IdedExpr, index: &IdedExpr) -> R {
        let d = self.d;
        if let Some(key) = ast::string_literal(index) {
            let table = self.root_ident(obj);
            if self.is_json_variable_root(table) {
                self.d.validate_key_name(key)?;
                return self.build_json_path(e);
            }
            // A key of a JSON column, `t.doc["k"]`: a path, as `t.doc.k` is
            // in `member_dot`.
            if let Some(table) = table.filter(|t| !self.is_comprehension_var(t)) {
                // Only when the chain starts at the table: `t.rows[0]["a"]`
                // stops at the numeric index, and `a` is no column of `t`.
                let (chain_root, parts) = self.collect_json_chain(e);
                if ast::ident(chain_root) == Some(table) && parts.len() >= 2 {
                    self.validate_field_in_schema(table, parts[0].name())?;
                    if self.is_field_json(table, parts[0].name()) {
                        return self.build_json_path(e);
                    }
                }
            }
            // Written bare after a dot: a field name.
            self.d.validate_field_name(key)?;
            self.visit(obj)?;
            self.w(".");
            self.w(key);
            return Ok(());
        }
        // An index into a list held in JSON is a step of its path, a literal
        // that reads nothing and a computed one included (SPEC.md, "JSON key
        // chains", "List indexes that read nothing").
        if self.json_list_index(e)? {
            return Ok(());
        }
        if let Some(i) = ast::int_literal(index) {
            // A literal index that is negative or 2^31 or more fails in CEL
            // on every list, and reads nothing (SPEC.md, "JSON key chains",
            // "List indexes that read nothing").
            if i < 0 || i > i64::from(i32::MAX) {
                if !d.supports_list_index() {
                    return Err(Error::UnsupportedDialectFeature(format!(
                        "list indexing is not supported by {}",
                        d.display_name()
                    )));
                }
                self.w("NULL");
                return Ok(());
            }
            if self.is_string_element(e, obj) {
                let column = self.is_native_list_column(obj);
                return d.write_string_list_index_const(
                    self,
                    &mut |c: &mut Converter| c.visit_subscript_operand(obj),
                    i,
                    column,
                );
            }
            return d.write_list_index_const(
                self,
                &mut |c: &mut Converter| c.visit_subscript_operand(obj),
                i,
            );
        }
        if self.is_string_element(e, obj) {
            return d.write_string_list_index(
                self,
                &mut |c: &mut Converter| c.visit_subscript_operand(obj),
                &mut |c: &mut Converter| c.visit(index),
            );
        }
        d.write_list_index(
            self,
            &mut |c: &mut Converter| c.visit_subscript_operand(obj),
            &mut |c: &mut Converter| c.visit(index),
        )
    }

    /// Whether the element `e` of the list `obj` is a string: the list's
    /// elements may be strings and are not lists, or `e` is an operand of a
    /// string concatenation (SPEC.md, "Indexes into lists of strings on
    /// MySQL").
    fn is_string_element(&self, e: &IdedExpr, obj: &IdedExpr) -> bool {
        if self.is_list_of_lists_column(obj)
            || ast::list(obj)
                .is_some_and(|l| !l.is_empty() && l.iter().all(|x| ast::list(x).is_some()))
        {
            return false;
        }
        self.concat_operands.contains(&e.id) || self.elements_may_be_strings(obj, &mut Vec::new())
    }

    /// The list being subscripted, parenthesized where the dialect subscripts
    /// only a column without them, and where it is a `CASE` expression.
    fn visit_subscript_operand(&mut self, obj: &IdedExpr) -> R {
        // An element of a list of lists takes its subscript after the
        // other: `(ARRAY[ARRAY['a']])[1][1]`, where `(...)[1]` of a
        // two-dimensional array is NULL (SPEC.md, "Lists of lists").
        let nested_index =
            matches!(ast::binary(obj, op::INDEX), Some((_, i)) if ast::string_literal(i).is_none());
        if nested_index && self.d.subscript_needs_parentheses() {
            return self.visit(obj);
        }
        if (self.d.subscript_needs_parentheses() && !self.is_column_reference(obj))
            || ast::is_binary_or_ternary(obj)
            || self.split_with_case_limit(obj)
        {
            self.w("(");
            self.visit(obj)?;
            self.w(")");
            return Ok(());
        }
        self.visit(obj)
    }

    /// A plain `name` or `table.field` (not JSON), or a subscript of one.
    fn is_column_reference(&self, e: &IdedExpr) -> bool {
        if ast::ident(e).is_some() {
            return true;
        }
        if let Some((op::INDEX, None, [obj, _])) = ast::call(e) {
            return self.is_column_reference(obj);
        }
        if let Some((obj, field)) = ast::select(e) {
            let Some(root) = self.root_ident(obj) else {
                return false;
            };
            if self.is_json_variable_root(Some(root)) {
                return false;
            }
            if !self.is_comprehension_var(root) && self.is_field_json(root, first_field(obj, field))
            {
                return false;
            }
            return self.is_column_reference(obj);
        }
        false
    }

    fn ident(&mut self, name: &str) -> R {
        if self.is_comprehension_var(name) {
            let d = self.d;
            d.write_comprehension_element(self, name);
            return Ok(());
        }
        let resolved = self
            .opts
            .column_aliases
            .iter()
            .find(|(n, _)| n == name)
            .map_or(name, |(_, column)| column.as_str())
            .to_string();
        self.d.validate_column_name(&resolved)?;
        self.w(&resolved);
        Ok(())
    }

    // ---- Literals ----

    /// A literal; `typed` writes a bytes literal in a form that is binary on
    /// its own.
    fn literal(&mut self, l: &LiteralValue, typed: bool) -> R {
        match l {
            LiteralValue::Null => self.w("NULL"),
            LiteralValue::Boolean(b) => self.w(if *b.inner() { "TRUE" } else { "FALSE" }),
            LiteralValue::Int(i) => {
                if self.parameterize {
                    self.write_param(Value::Int(*i.inner()));
                } else {
                    self.w(&i.inner().to_string());
                }
            }
            LiteralValue::UInt(u) => {
                if self.parameterize {
                    self.write_param(Value::Uint(*u.inner()));
                } else {
                    let d = self.d;
                    d.write_uint_literal(self, *u.inner());
                }
            }
            LiteralValue::Double(x) => {
                let x = *x.inner();
                if self.parameterize {
                    self.write_param(Value::Double(x));
                } else if x.is_finite() {
                    self.w(&util::format_double(x));
                } else {
                    return Err(Error::UnsupportedExpression(
                        "a double literal beyond the range of a double".into(),
                    ));
                }
            }
            LiteralValue::String(s) => self.write_string_value(s.inner())?,
            LiteralValue::Bytes(b) => {
                let b = b.inner();
                if !self.parameterize && b.len() > MAX_BYTE_ARRAY_LENGTH {
                    return Err(Error::InvalidArguments(format!(
                        "byte literal of {} bytes exceeds limit {MAX_BYTE_ARRAY_LENGTH}",
                        b.len()
                    )));
                }
                let d = self.d;
                if self.parameterize {
                    self.write_param(Value::Bytes(b.to_vec()));
                    return Ok(());
                }
                d.check_bytes_literal()?;
                if typed {
                    d.write_typed_bytes_literal(self, b);
                } else {
                    d.write_bytes_literal(self, b);
                }
            }
        }
        Ok(())
    }

    // ---- Schema helpers ----

    fn schema(&self, table: &str) -> Option<&crate::Schema> {
        self.opts
            .schemas
            .iter()
            .find(|(n, _)| n == table)
            .map(|(_, s)| s)
    }

    /// The field `name` of the first schema that declares one.
    fn find_any_field(&self, name: &str) -> Option<&FieldSchema> {
        self.opts
            .schemas
            .iter()
            .find_map(|(_, s)| s.find_field(name))
    }

    fn validate_field_in_schema(&self, table: &str, field: &str) -> R {
        if !self.opts.validate_schema {
            return Ok(());
        }
        let Some(schema) = self.schema(table) else {
            return Err(Error::InvalidSchema(format!(
                "table '{table}' not found in schemas"
            )));
        };
        if schema.find_field(field).is_none() {
            return Err(Error::InvalidSchema(format!(
                "field '{field}' not found in schema for '{table}'"
            )));
        }
        Ok(())
    }

    fn is_comprehension_var(&self, name: &str) -> bool {
        self.comprehension_vars.get(name).is_some_and(|n| *n > 0)
    }

    /// Whether `e` may give a string, as a string literal or a call that gives
    /// a string (`string(x)`, `name.lowerAscii()`) in it says, or an index
    /// into a list or map whose elements may be strings: `+` of such an
    /// operand is string concatenation. These count where the value of `e`
    /// may be them or be built from them; not inside a call whose result is
    /// never a string though its arguments may be (`size("abc")`,
    /// `int("5")`, `duration("90m").getMinutes()`, `name.indexOf("a")`, a
    /// comparison, a comprehension), nor in a conditional's condition or an
    /// index's key. `shadow` holds the iteration variables of the
    /// comprehensions being looked into, which hide columns and JSON
    /// variables of their names.
    fn may_give_string<'e>(&self, e: &'e IdedExpr, shadow: &mut Vec<&'e str>) -> bool {
        match &e.expr {
            Expr::Literal(LiteralValue::String(_)) => true,
            Expr::Literal(_) | Expr::Struct(_) | Expr::Unspecified => false,
            // A column declared with a text type.
            Expr::Ident(name) => {
                !shadow.contains(&name.as_str())
                    && !self.is_comprehension_var(name)
                    && !self.is_json_variable_name(name)
                    && self.find_any_field(name).is_some_and(is_text_field)
            }
            // A comprehension gives a boolean or a list.
            Expr::Comprehension(_) => false,
            Expr::Select(s) if s.test => false,
            Expr::Select(s) => {
                if self.root_ident(e).is_some_and(|r| shadow.contains(&r)) {
                    return false;
                }
                // A value of a JSON variable whose values are strings, or a
                // field of a table declared with a text type.
                let (root, parts) = self.collect_json_chain(e);
                if let Some(r) = ast::ident(root) {
                    if self.is_json_variable_root(Some(r)) && !self.is_comprehension_var(r) {
                        return self
                            .opts
                            .json_variables
                            .iter()
                            .any(|(n, t)| n == r && t.as_deref() == Some("string"))
                            && parts.len() == 1;
                    }
                    if !self.is_comprehension_var(r)
                        && parts.len() == 1
                        && self
                            .schema(r)
                            .and_then(|sc| sc.find_field(parts[0].name()))
                            .is_some_and(is_text_field)
                    {
                        return true;
                    }
                    // A field of a column, a JSON value or an element: not
                    // known to be a string. Not looked into again, so that
                    // a chain is read once.
                    return false;
                }
                self.may_give_string(&s.operand, shadow)
            }
            Expr::List(l) => l.elements.iter().any(|x| self.may_give_string(x, shadow)),
            Expr::Map(m) => m.entries.iter().any(|entry| match &entry.expr {
                EntryExpr::MapEntry(me) => self.may_give_string(&me.value, shadow),
                _ => false,
            }),
            Expr::Call(c) => match (c.func_name.as_str(), c.target.as_deref(), &c.args[..]) {
                (op::CONDITIONAL, None, [_, a, b]) => {
                    self.may_give_string(a, shadow) || self.may_give_string(b, shadow)
                }
                (op::INDEX, None, [obj, _]) => self.elements_may_be_strings(obj, shadow),
                (f, None, _) if ast::precedence(f) > 0 && f != op::ADD => false,
                (f, target, _) if gives_no_string(f, target.is_some()) => false,
                (f, target, _) if gives_string(f, target.is_some()) => true,
                (_, target, args) => {
                    target.is_some_and(|t| self.may_give_string(t, shadow))
                        || args.iter().any(|x| self.may_give_string(x, shadow))
                }
            },
        }
    }

    /// Whether the elements (the values, of a map) of the list or map `e`
    /// may be strings: `e` is a literal holding one, `split()`, a list
    /// column or JSON list of strings, `filter()` of such a list, `map()`
    /// whose transform may give a string (or is the iteration variable over
    /// such a list), an element of a literal list of such lists, or a
    /// concatenation or conditional with such an operand or branch.
    fn elements_may_be_strings<'e>(&self, e: &'e IdedExpr, shadow: &mut Vec<&'e str>) -> bool {
        match &e.expr {
            Expr::List(l) => l.elements.iter().any(|x| self.may_give_string(x, shadow)),
            Expr::Map(m) => m.entries.iter().any(|entry| match &entry.expr {
                EntryExpr::MapEntry(me) => self.may_give_string(&me.value, shadow),
                _ => false,
            }),
            Expr::Comprehension(_) => {
                let Some(comp) = ast::comprehension(e) else {
                    return false;
                };
                match comp.kind {
                    ast::CompKind::Filter => self.elements_may_be_strings(comp.range, shadow),
                    ast::CompKind::Map | ast::CompKind::MapFilter => {
                        let Some(t) = comp.transform else {
                            return false;
                        };
                        if ast::ident(t) == Some(comp.var) {
                            return self.elements_may_be_strings(comp.range, shadow);
                        }
                        shadow.push(comp.var);
                        let found = self.may_give_string(t, shadow);
                        shadow.pop();
                        found
                    }
                    _ => false,
                }
            }
            Expr::Call(c) => match (c.func_name.as_str(), c.target.as_deref(), &c.args[..]) {
                (op::CONDITIONAL, None, [_, a, b]) => {
                    self.elements_may_be_strings(a, shadow)
                        || self.elements_may_be_strings(b, shadow)
                }
                (op::ADD, None, [a, b]) => {
                    self.elements_may_be_strings(a, shadow)
                        || self.elements_may_be_strings(b, shadow)
                }
                ("split", Some(_), _) => true,
                // An element of a literal list of lists.
                (op::INDEX, None, [obj, _]) => match &obj.expr {
                    Expr::List(l) => l
                        .elements
                        .iter()
                        .any(|x| self.elements_may_be_strings(x, shadow)),
                    _ => false,
                },
                _ => false,
            },
            Expr::Ident(_) | Expr::Select(_) => {
                if self.root_ident(e).is_some_and(|r| shadow.contains(&r)) {
                    return false;
                }
                self.is_string_list(e)
            }
            _ => false,
        }
    }

    /// Whether `e` is a list column of strings (repeated, not JSON, of a
    /// text type) or a JSON list declared to hold strings.
    fn is_string_list(&self, e: &IdedExpr) -> bool {
        if self.json_list_element_type(e).as_deref() == Some("string") {
            return true;
        }
        if !self.is_native_list_column(e) {
            return false;
        }
        let field = match ast::ident(e) {
            Some(name) => self.find_any_field(name),
            None => self.object_path_field(e),
        };
        field.is_some_and(|f| {
            let t = if f.element_type.trim().is_empty() {
                &f.type_name
            } else {
                &f.element_type
            };
            crate::schema::is_text_type(t)
        })
    }

    /// The root identifier of a chain of fields, indexes and method calls.
    fn root_ident<'e>(&self, e: &'e IdedExpr) -> Option<&'e str> {
        let mut e = e;
        loop {
            match &e.expr {
                Expr::Ident(n) => return Some(n),
                Expr::Select(s) => e = &s.operand,
                Expr::Call(c) => match (c.target.as_deref(), c.func_name.as_str(), &c.args[..]) {
                    (Some(t), _, _) => e = t,
                    (None, op::INDEX, [obj, _]) => e = obj,
                    _ => return None,
                },
                _ => return None,
            }
        }
    }
}

/// Whether `e` is a node through which a JSON int stays cast: arithmetic, an
/// index, a conditional (its branches; its condition is a comparison or a
/// column), a timestamp accessor (which ends it for its own operand), or a
/// node that is not a call (a field, an identifier, a literal).
fn is_arithmetic_or_index(e: &IdedExpr) -> bool {
    match &e.expr {
        Expr::Call(c) if c.target.is_some() => timestamps::accessor_part(&c.func_name).is_some(),
        Expr::Call(c) => matches!(
            c.func_name.as_str(),
            op::ADD
                | op::SUBTRACT
                | op::MULTIPLY
                | op::DIVIDE
                | op::MODULO
                | op::NEGATE
                | op::INDEX
                | op::CONDITIONAL
        ),
        Expr::Comprehension(_) | Expr::List(_) | Expr::Map(_) => false,
        _ => true,
    }
}

/// The field that `obj.field` reads of the table its chain starts from: the
/// field selected directly on the root identifier, through fields and list
/// indexes by an int literal (`t.doc.rows[0].a`), or `fallback`.
fn first_field<'e>(obj: &'e IdedExpr, fallback: &'e str) -> &'e str {
    let mut e = obj;
    loop {
        if let Some((operand, field)) = ast::select(e) {
            if ast::ident(operand).is_some() {
                return field;
            }
            e = operand;
        } else if let Some((list, index)) = ast::binary(e, op::INDEX) {
            if json::interior_index(index).is_none() {
                return fallback;
            }
            e = list;
        } else {
            return fallback;
        }
    }
}

/// The value of `e` if it is an int or uint literal, or the negation of one.
fn int_literal_value(e: &IdedExpr) -> Option<i128> {
    if let Some(x) = ast::unary(e, op::NEGATE) {
        return int_literal_value(x).map(|v| -v);
    }
    match ast::literal(e)? {
        LiteralValue::Int(i) => Some(i128::from(*i.inner())),
        LiteralValue::UInt(u) => Some(i128::from(*u.inner())),
        _ => None,
    }
}

/// Whether a schema field is a single value of a text type (not a list,
/// not JSON).
fn is_text_field(f: &FieldSchema) -> bool {
    if f.repeated || f.is_json || f.is_jsonb {
        return false;
    }
    crate::schema::is_text_type(&f.type_name)
}

/// Whether the function or method `f` always gives a string: `string(x)`
/// and the string methods of the strings extension.
fn gives_string(f: &str, method: bool) -> bool {
    if method {
        matches!(
            f,
            "lowerAscii"
                | "upperAscii"
                | "trim"
                | "substring"
                | "replace"
                | "reverse"
                | "charAt"
                | "format"
                | "join"
        )
    } else {
        f == "string"
    }
}

/// Whether the function or method `f` gives a number, a boolean, a
/// timestamp or a duration, whatever its arguments.
fn gives_no_string(f: &str, method: bool) -> bool {
    if method && timestamps::accessor_part(f).is_some() {
        return true;
    }
    if !method && timestamps::TEMPORAL_FUNCTIONS.contains(&f) {
        return true;
    }
    matches!(
        f,
        "size"
            | "int"
            | "uint"
            | "double"
            | "bool"
            | "matches"
            | "contains"
            | "startsWith"
            | "endsWith"
            | "indexOf"
            | "lastIndexOf"
    )
}
