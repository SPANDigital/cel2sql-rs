//! JSON: JSON variables, JSON columns declared in a schema, and the elements
//! of JSON arrays of objects.
//!
//! A path such as `page.title`, `doc["k"]` or `product.metadata.specs.color`
//! is collected into its root and its keys. On a JSON variable (or an
//! iteration variable over JSON objects) every key is a JSON key; on a table
//! the first key is the JSON column and the rest are JSON keys.

use cel::IdedExpr;
use cel::common::ast::Expr;

use super::{Converter, first_field};
use crate::Error;
use crate::ast::{self, op};
use crate::dialect::{F, R};
use crate::path::Step;

/// The JSON value a path reads its keys from: a root expression, and the
/// JSON column of the table it names, if it is a table.
pub(super) struct JsonBase<'e> {
    root: &'e IdedExpr,
    column: Option<String>,
}

/// A list held in JSON: the path to it, and whether it is jsonb on
/// PostgreSQL.
pub(super) struct JsonArraySource<'e> {
    root: &'e IdedExpr,
    parts: Vec<Step>,
    root_is_column: bool,
    pub is_jsonb: bool,
}

/// Splits `root.a["b"].c` into its root and the keys `[a, b, c]`. A field
/// (a `has()` test included) and an index by a string literal are each one
/// key. A list index by an int literal between keys, `tree.rows[0].a`, is a
/// step too, [`Step::Index`] (SPEC.md, "JSON key
/// chains", "A chain after a list index"); one at the top of `e` or next to
/// the root is not, and ends the chain.
pub(super) fn collect_json_chain(e: &IdedExpr) -> (&IdedExpr, Vec<Step>) {
    let mut parts = Vec::new();
    let mut nodes = Vec::new();
    let mut cur = e;
    loop {
        match &cur.expr {
            Expr::Select(s) => {
                parts.push(Step::Key(s.field.clone()));
                nodes.push(cur);
                cur = &s.operand;
            }
            Expr::Call(c)
                if c.func_name == op::INDEX && c.target.is_none() && c.args.len() == 2 =>
            {
                if let Some(key) = ast::string_literal(&c.args[1]) {
                    parts.push(Step::Key(key.to_string()));
                } else if let Some(i) = interior_index(&c.args[1]).filter(|_| !parts.is_empty()) {
                    parts.push(Step::Index(i as u32));
                } else {
                    break;
                }
                nodes.push(cur);
                cur = &c.args[0];
            }
            _ => break,
        }
    }
    // An index next to the root reads the root as a list: not a step.
    while parts.last().is_some_and(Step::is_index) {
        parts.pop();
        cur = nodes.pop().expect("a node per part");
    }
    parts.reverse();
    (cur, parts)
}

/// The value of a list index that may be a step of a JSON path: an int
/// literal from 0 to 2^31 - 1, as a list index into JSON is.
pub(super) fn interior_index(e: &IdedExpr) -> Option<i64> {
    ast::int_literal(e).filter(|i| (0..=i64::from(i32::MAX)).contains(i))
}

/// Whether `e` is a field or an index by a string literal.
fn is_json_step(e: &IdedExpr) -> bool {
    if ast::select(e).is_some() {
        return true;
    }
    matches!(ast::binary(e, op::INDEX), Some((_, key)) if ast::string_literal(key).is_some())
}

impl Converter {
    /// Checks each step of a JSON path before any is written: a key is a
    /// plain name, and a list index is one the dialect can write. A key
    /// that is not a plain name (`"[0]"`, quotes, brackets) fails with
    /// `invalid-field-name` (SPEC.md, "JSON keys").
    pub(super) fn validate_steps(&self, steps: &[Step]) -> R {
        for step in steps {
            match step {
                Step::Key(k) => self.d.validate_key_name(k)?,
                Step::Index(_) => self.d.validate_path_index()?,
            }
        }
        Ok(())
    }

    /// Whether `name` was given as a JSON variable.
    pub(super) fn is_json_variable_name(&self, name: &str) -> bool {
        self.opts.json_variables.iter().any(|(n, _)| n == name)
    }

    /// Whether `name` is the root of a JSON path: a JSON variable, or an
    /// iteration variable over a JSON array of objects. Any other iteration
    /// variable shadows a JSON variable of its name.
    pub(super) fn is_json_variable_root(&self, name: Option<&str>) -> bool {
        let Some(name) = name else {
            return false;
        };
        if self.is_comprehension_var(name) {
            return self.json_element_vars.contains_key(name);
        }
        self.is_json_variable_name(name)
    }

    /// Whether `e` is a JSON variable whose type says nothing of its value
    /// (`dyn`), not hidden by an iteration variable: used as a list, it is
    /// read as a list under a key is, with the column in place of the path
    /// (SPEC.md, "JSON lists", "A JSON list that is a variable").
    pub(super) fn is_json_list_variable(&self, e: &IdedExpr) -> bool {
        ast::ident(e).is_some_and(|name| self.is_dyn_json_variable(name))
    }

    /// Whether `name` is a JSON variable whose type says nothing of its
    /// values (`dyn`), not hidden by an iteration variable: its keys, at any
    /// depth, are `dyn` values (SPEC.md, "Missing keys and JSON null").
    pub(super) fn is_dyn_json_variable(&self, name: &str) -> bool {
        !self.is_comprehension_var(name)
            && self
                .opts
                .json_variables
                .iter()
                .any(|(n, t)| n == name && matches!(t.as_deref(), None | Some("dyn")))
    }

    pub(super) fn is_field_json(&self, table: &str, field: &str) -> bool {
        self.schema(table)
            .and_then(|s| s.find_field(field))
            .is_some_and(|f| f.is_json || f.is_jsonb)
    }

    pub(super) fn is_field_jsonb(&self, table: &str, field: &str) -> bool {
        self.schema(table)
            .and_then(|s| s.find_field(field))
            .is_some_and(|f| f.is_jsonb)
    }

    /// Whether `table.json_column...` reads a JSON column.
    pub(super) fn is_nested_json_field(&self, obj: &IdedExpr, field: &str) -> bool {
        match self.root_ident(obj) {
            Some(table) => self.is_field_json(table, first_field(obj, field)),
            None => false,
        }
    }

    /// Whether the root of a JSON path is jsonb on PostgreSQL: JSON variables
    /// are; an iteration variable over JSON objects is as its array is.
    pub(super) fn json_root_is_jsonb(&self, name: Option<&str>) -> bool {
        match name {
            Some(n) => self.json_element_vars.get(n).copied().unwrap_or(true),
            None => true,
        }
    }

    /// The declared CEL type of the values of the JSON variable `root`, for a
    /// path of one key.
    fn json_value_type(&self, root: &str, parts: &[Step]) -> Option<&str> {
        if parts.len() != 1 {
            return None;
        }
        self.opts
            .json_variables
            .iter()
            .find(|(n, _)| n == root)
            .and_then(|(_, t)| t.as_deref())
    }

    fn is_json_number(&self, root: &str, parts: &[Step]) -> bool {
        matches!(
            self.json_value_type(root, parts),
            Some("int" | "uint" | "double")
        )
    }

    /// The number of JSON keys `e` reads as text, or 0 if it is not a JSON
    /// access written as text.
    pub(super) fn json_access_steps(&self, e: &IdedExpr) -> usize {
        if let Some((_, parts, root_is_column, _)) = self.json_list_index_source(e) {
            // The keys and the index: two steps at least. An element of a
            // list of numbers is written as a number.
            if matches!(
                self.json_list_index_element_type(e).as_deref(),
                Some("int" | "uint" | "double")
            ) {
                return 0;
            }
            return parts.len() + usize::from(root_is_column);
        }
        if !is_json_step(e) {
            return 0;
        }
        let (root_node, parts) = collect_json_chain(e);
        let root = ast::ident(root_node);
        if self.is_json_variable_root(root) {
            return if self.is_json_number(root.unwrap_or_default(), &parts) {
                0
            } else {
                parts.len()
            };
        }
        let (Some((obj, field)), Some(root)) = (ast::select(e), root) else {
            return 0;
        };
        if !self.is_field_json(root, first_field(obj, field)) {
            return 0;
        }
        parts.len().saturating_sub(1)
    }

    /// Whether `e` is a value of a JSON variable written as a number.
    pub(super) fn is_json_number_access(&self, e: &IdedExpr) -> bool {
        if self.json_list_index_source(e).is_some() {
            return matches!(
                self.json_list_index_element_type(e).as_deref(),
                Some("int" | "uint" | "double")
            );
        }
        if !is_json_step(e) {
            return false;
        }
        let (root_node, parts) = collect_json_chain(e);
        match ast::ident(root_node) {
            Some(root) => {
                self.is_json_variable_root(Some(root)) && self.is_json_number(root, &parts)
            }
            None => false,
        }
    }

    /// Whether `e` is a value of a JSON variable whose values are ints
    /// (`map<string,int>`).
    pub(super) fn is_json_int_access(&self, e: &IdedExpr) -> bool {
        if self.json_list_index_source(e).is_some() {
            return matches!(
                self.json_list_index_element_type(e).as_deref(),
                Some("int" | "uint")
            );
        }
        if !is_json_step(e) {
            return false;
        }
        let (root_node, parts) = collect_json_chain(e);
        match ast::ident(root_node) {
            Some(root) => {
                self.is_json_variable_root(Some(root))
                    && matches!(self.json_value_type(root, &parts), Some("int" | "uint"))
            }
            None => false,
        }
    }

    /// Whether `e` is a value of a JSON variable whose values are uints.
    pub(super) fn is_json_uint_access(&self, e: &IdedExpr) -> bool {
        if self.json_list_index_source(e).is_some() {
            return self.json_list_index_element_type(e).as_deref() == Some("uint");
        }
        if !is_json_step(e) {
            return false;
        }
        let (root_node, parts) = collect_json_chain(e);
        match ast::ident(root_node) {
            Some(root) => {
                self.is_json_variable_root(Some(root))
                    && self.json_value_type(root, &parts) == Some("uint")
            }
            None => false,
        }
    }

    /// Whether `e` is a JSON value of CEL type `dyn` read as text: a field of
    /// a JSON column, of an iteration variable over JSON objects, or of a
    /// `dyn` JSON variable (`tree.a.b`); not a value of a `map<K,V>`
    /// variable, which has the type `V`.
    pub(super) fn is_json_text_access(&self, e: &IdedExpr) -> bool {
        // An element read by an index has its own path, and a declared type
        // where its list has one.
        if self.json_access_steps(e) == 0 || self.json_list_index_source(e).is_some() {
            return false;
        }
        match ast::ident(collect_json_chain(e).0) {
            Some(r) if !self.is_comprehension_var(r) && self.is_json_variable_root(Some(r)) => {
                self.is_dyn_json_variable(r)
            }
            _ => true,
        }
    }

    /// Whether `e` is read from a JSON key, which may be missing.
    pub(super) fn is_json_value(&self, e: &IdedExpr) -> bool {
        self.json_access_steps(e) > 0 || self.is_json_number_access(e)
    }

    /// The operand of a comparison that is a `dyn` JSON value, if exactly one is.
    pub(super) fn json_null_operand<'e>(
        &self,
        lhs: &'e IdedExpr,
        rhs: &'e IdedExpr,
    ) -> Option<&'e IdedExpr> {
        match (self.is_json_text_access(lhs), self.is_json_text_access(rhs)) {
            (true, false) => Some(lhs),
            (false, true) => Some(rhs),
            _ => None,
        }
    }

    /// Whether `e` is a number to CEL whatever its operands (SPEC.md, "JSON
    /// numbers").
    pub(super) fn says_number(&self, e: &IdedExpr) -> bool {
        if ast::is_numeric_literal(e) || self.is_json_number_access(e) {
            return true;
        }
        match ast::call(e) {
            Some((op::MULTIPLY | op::DIVIDE | op::MODULO, None, [_, _])) => true,
            Some((op::NEGATE, None, [_])) => true,
            Some((op::ADD | op::SUBTRACT, None, [l, r])) => {
                self.says_number(l) || self.says_number(r)
            }
            _ => false,
        }
    }

    /// Writes the JSON value `e` read as text as a number.
    pub(super) fn write_as_json_number(&mut self, e: &IdedExpr) -> R {
        let d = self.d;
        d.write_json_number(self, &mut |c: &mut Converter| c.visit(e))
    }

    /// Writes `obj[index]` where `obj` is a list read from a JSON key: the
    /// index is part of the path (SPEC.md, "JSON list index"). False, with
    /// nothing written, where `obj` is not such a list.
    pub(super) fn json_list_index(&mut self, e: &IdedExpr) -> Result<bool, Error> {
        let Some((root_node, parts, root_is_column, index)) = self.json_list_index_source(e) else {
            return Ok(false);
        };
        self.validate_steps(&parts)?;
        let (base, keys) = self.json_path_base(root_node, &parts, root_is_column);
        let element = self.json_list_index_element_type(e);
        let d = self.d;
        let mut write_path = |c: &mut Converter| {
            d.write_json_path_index(
                c,
                &mut |c: &mut Converter| c.write_json_base(&base),
                &keys,
                index,
            )
        };
        // An element of a list of numbers is a number, as a value of a JSON
        // variable of numbers is.
        self.write_json_typed(element.as_deref(), &mut write_path)?;
        Ok(true)
    }

    /// For `obj[i]` from [`Converter::is_untyped_json_list_index`]: `CASE
    /// WHEN <element is JSON null> THEN <if_null> ELSE <comparison> END`. The
    /// element is a `dyn` value, and an index is a path step like a key
    /// (SPEC.md, "Missing keys and JSON null"). Where the other operand may
    /// fail (`other`), the condition also requires it to be present.
    pub(super) fn write_json_index_null_guarded(
        &mut self,
        e: &IdedExpr,
        if_null: bool,
        other: Option<(&IdedExpr, bool)>,
        f: &str,
        comparison: F,
    ) -> R {
        self.w("CASE WHEN ");
        self.write_json_index_null_test_of(e)?;
        self.write_present_test(e, other, f)?;
        self.w(if if_null {
            " THEN TRUE ELSE "
        } else {
            " THEN FALSE ELSE "
        });
        comparison(self)?;
        self.w(" END");
        Ok(())
    }

    /// The JSON-null test of `obj[i]` from
    /// [`Converter::is_untyped_json_list_index`].
    pub(super) fn write_json_index_null_test_of(&mut self, e: &IdedExpr) -> R {
        let (root_node, parts, root_is_column, index) = self
            .json_list_index_source(e)
            .expect("an index into a list held in JSON");
        self.validate_steps(&parts)?;
        // The storage of the root: a JSON variable is jsonb, a JSON column
        // as its schema says, whether or not a list type is declared.
        let is_jsonb = match ast::ident(root_node) {
            Some(root) if root_is_column => self.json_root_is_jsonb(Some(root)),
            Some(table) => parts
                .first()
                .is_some_and(|first| self.is_field_jsonb(table, first.name())),
            None => false,
        };
        let (base, keys) = self.json_path_base(root_node, &parts, root_is_column);
        let d = self.d;
        d.write_json_index_null_test(
            self,
            &mut |c: &mut Converter| c.write_json_base(&base),
            &keys,
            index,
            is_jsonb,
        )
    }

    /// The CEL element type of a list held in JSON, where it is declared:
    /// `T` of a JSON variable's `list<T>` values, or the element type of a
    /// repeated JSON column (`string` for a text type, `dyn` for JSON or
    /// none). `None` where it is not known.
    pub(super) fn json_list_element_type(&self, e: &IdedExpr) -> Option<String> {
        let src = self.json_array_source(e, true)?;
        let root = ast::ident(src.root)?;
        if src.parts.is_empty() {
            // A dyn variable.
            return Some("dyn".to_string());
        }
        if src.root_is_column {
            let t = self.json_value_type(root, &src.parts)?.trim();
            return Some(
                t.strip_prefix("list<")?
                    .strip_suffix('>')?
                    .trim()
                    .to_string(),
            );
        }
        if src.parts.len() != 1 {
            return None;
        }
        let field = self.schema(root)?.find_field(src.parts[0].name())?;
        let t = field.element_type.trim().to_ascii_lowercase();
        if crate::schema::is_text_type(&t) {
            return Some("string".to_string());
        }
        Some(
            match t.as_str() {
                "" | "json" | "jsonb" | "nested" | "dyn" => "dyn",
                "int" | "integer" | "bigint" | "int64" => "int",
                "double" | "float" | "real" | "float64" | "numeric" => "double",
                "bool" | "boolean" => "bool",
                other => other,
            }
            .to_string(),
        )
    }

    /// The declared element type of a list held in JSON whose elements are
    /// numbers: `int`, `uint` or `double` (SPEC.md, "JSON lists", "JSON
    /// lists of numbers").
    pub(super) fn json_number_list_type(&self, e: &IdedExpr) -> Option<String> {
        self.json_list_element_type(e)
            .filter(|t| matches!(t.as_str(), "int" | "uint" | "double"))
    }

    /// `obj[i]`, an int literal index into a list read from a JSON key: the
    /// root, the keys, whether the root is a JSON variable, and the index.
    pub(super) fn json_list_index_source<'e>(
        &self,
        e: &'e IdedExpr,
    ) -> Option<(&'e IdedExpr, Vec<Step>, bool, i64)> {
        let (obj, index) = ast::binary(e, op::INDEX)?;
        let index = ast::int_literal(index).filter(|i| (0..=i64::from(i32::MAX)).contains(i))?;
        if self.is_json_list_variable(obj) {
            return Some((obj, Vec::new(), true, index));
        }
        if !is_json_step(obj) {
            return None;
        }
        let (root_node, parts) = collect_json_chain(obj);
        let root = ast::ident(root_node);
        let root_is_column = self.is_json_variable_root(root);
        if root_is_column {
            if self.is_json_number(root.unwrap_or_default(), &parts) {
                return None;
            }
        } else {
            // A path inside a JSON column, or a JSON column declared
            // repeated, itself a list held in JSON.
            let table = root?;
            if parts.is_empty()
                || self.is_comprehension_var(table)
                || !self.is_field_json(table, parts[0].name())
                || (parts.len() == 1 && !self.is_field_array(table, parts[0].name()))
            {
                return None;
            }
        }
        Some((root_node, parts, root_is_column, index))
    }

    /// The declared CEL type of the element `e` reads, for an index into a
    /// value of a JSON variable whose values are lists (`list<int>` gives
    /// `int`).
    fn json_list_index_element_type(&self, e: &IdedExpr) -> Option<String> {
        let (root_node, parts, root_is_column, _) = self.json_list_index_source(e)?;
        if !root_is_column {
            // A repeated JSON column: its declared element type.
            if parts.len() != 1 {
                return None;
            }
            let (obj, _) = ast::binary(e, op::INDEX)?;
            return self.json_list_element_type(obj).filter(|t| t != "dyn");
        }
        let t = self.json_value_type(ast::ident(root_node)?, &parts)?.trim();
        Some(
            t.strip_prefix("list<")?
                .strip_suffix('>')?
                .trim()
                .to_string(),
        )
    }

    /// Whether `e` is an index into a list held in JSON whose type says
    /// nothing of its elements (a `dyn` variable, a repeated JSON column
    /// with no element type): it is taken as the value it is compared with
    /// says (SPEC.md, "JSON lists", "An element compared with a value").
    pub(super) fn is_untyped_json_list_index(&self, e: &IdedExpr) -> bool {
        self.json_list_index_source(e).is_some()
            && matches!(
                self.json_list_index_element_type(e).as_deref(),
                None | Some("dyn")
            )
    }

    /// Writes a JSON value written by `write_path` as its declared CEL type
    /// `value_type`: a uint cast to an exact type (refused where there is
    /// none), an int cast to the integer type in integer arithmetic, another
    /// number as a JSON number, and anything else as it is.
    fn write_json_typed(&mut self, value_type: Option<&str>, write_path: F) -> R {
        let d = self.d;
        match value_type {
            Some("uint") => {
                // Cast to an exact type wherever it is (SPEC.md, "JSON
                // uints").
                let Some(t) = d.json_uint_type() else {
                    return Err(Error::UnsupportedDialectFeature(format!(
                        "a JSON uint is not supported by {}: it has no exact type for values above 2^63 - 1",
                        d.display_name()
                    )));
                };
                self.w("CAST(");
                write_path(self)?;
                self.w(" AS ");
                self.w(t);
                self.w(")");
                Ok(())
            }
            Some("int") if self.json_int_cast => d.write_json_int(self, "int", write_path),
            Some("int" | "double") => d.write_json_number(self, write_path),
            _ => write_path(self),
        }
    }

    /// Writes the path `e` as a JSON access; a value of a JSON variable whose
    /// values are numbers as a number.
    pub(super) fn build_json_path(&mut self, e: &IdedExpr) -> R {
        let (root_node, parts) = collect_json_chain(e);
        let root = ast::ident(root_node);
        let root_is_column = self.is_json_variable_root(root);
        if root_is_column && self.is_json_number(root.unwrap_or_default(), &parts) {
            let value_type = self
                .json_value_type(root.unwrap_or_default(), &parts)
                .map(str::to_string);
            return self.write_json_typed(value_type.as_deref(), &mut |c: &mut Converter| {
                c.emit_json_path(root_node, &parts, true, false)
            });
        }
        self.emit_json_path(root_node, &parts, root_is_column, false)
    }

    /// The base and keys of a `(root, parts)` chain.
    fn json_path_base<'e>(
        &self,
        root: &'e IdedExpr,
        parts: &[Step],
        root_is_column: bool,
    ) -> (JsonBase<'e>, Vec<Step>) {
        if root_is_column {
            return (JsonBase { root, column: None }, parts.to_vec());
        }
        (
            JsonBase {
                root,
                column: Some(parts[0].name().to_string()),
            },
            parts[1..].to_vec(),
        )
    }

    /// Writes the JSON value the keys are read from. A JSON column
    /// `table.col` is written bare, so it is a column name (reserved words,
    /// the dialect's column-name limit); only the keys inside the path are
    /// exempt (SPEC.md, "Reserved words", "JSON keys").
    pub(super) fn write_json_base(&mut self, base: &JsonBase<'_>) -> R {
        if let Some(column) = &base.column {
            self.d.validate_column_name(column)?;
        }
        self.visit(base.root)?;
        if let Some(column) = &base.column {
            self.w(".");
            self.w(column);
        }
        Ok(())
    }

    /// Writes a `(root, parts)` chain: the last key as text, or as JSON with
    /// `as_json`.
    pub(super) fn emit_json_path(
        &mut self,
        root: &IdedExpr,
        parts: &[Step],
        root_is_column: bool,
        as_json: bool,
    ) -> R {
        // Each key is a step below the current depth, and the root one more.
        self.check_chain_steps(parts.len())?;
        self.validate_steps(parts)?;
        if parts.is_empty() {
            return self.visit(root);
        }
        let (base, keys) = self.json_path_base(root, parts, root_is_column);
        if keys.is_empty() {
            return self.write_json_base(&base);
        }
        let d = self.d;
        let mut write_base = |c: &mut Converter| c.write_json_base(&base);
        if as_json {
            d.write_json_path_as_json(self, &mut write_base, &keys)
        } else {
            d.write_json_path(self, &mut write_base, &keys)
        }
    }

    /// For a `dyn` JSON value: the JSON value its keys are read from, the
    /// keys, and whether it is jsonb.
    pub(super) fn json_value_path<'e>(&self, e: &'e IdedExpr) -> (JsonBase<'e>, Vec<Step>, bool) {
        let (root_node, parts) = collect_json_chain(e);
        let root = ast::ident(root_node);
        if self.is_json_variable_root(root) {
            let (base, keys) = self.json_path_base(root_node, &parts, true);
            return (base, keys, self.json_root_is_jsonb(root));
        }
        let is_jsonb = root.is_some_and(|r| self.is_field_jsonb(r, parts[0].name()));
        let (base, keys) = self.json_path_base(root_node, &parts, false);
        (base, keys, is_jsonb)
    }

    /// A list held in JSON: `doc.labels` on a JSON variable, or a JSON column
    /// `table.col` or a path inside one. With `require_list`, only a value
    /// that is a list: a JSON variable whose values are lists or `dyn`, a
    /// JSON column declared repeated, or a value below a JSON column.
    pub(super) fn json_array_source<'e>(
        &self,
        e: &'e IdedExpr,
        require_list: bool,
    ) -> Option<JsonArraySource<'e>> {
        if self.is_json_list_variable(e) {
            return Some(JsonArraySource {
                root: e,
                parts: Vec::new(),
                root_is_column: true,
                is_jsonb: true,
            });
        }
        if !is_json_step(e) {
            return None;
        }
        let (root_node, parts) = collect_json_chain(e);
        let root = ast::ident(root_node)?;
        if parts.is_empty() {
            return None;
        }
        if self.is_json_variable_root(Some(root)) {
            let value_type = self.json_value_type(root, &parts).unwrap_or("");
            // An element of a JSON list is a `dyn` value, as a `dyn`
            // variable is (SPEC.md, "JSON key chains", "Chains on loop
            // elements").
            if require_list
                && !(value_type.starts_with("list")
                    || value_type == "dyn"
                    || self.is_dyn_json_variable(root)
                    || self.is_comprehension_var(root))
            {
                return None;
            }
            return Some(JsonArraySource {
                root: root_node,
                parts,
                root_is_column: true,
                is_jsonb: self.json_root_is_jsonb(Some(root)),
            });
        }
        if !self.is_comprehension_var(root) && self.is_field_json(root, parts[0].name()) {
            if require_list && parts.len() == 1 && !self.is_field_array(root, parts[0].name()) {
                return None;
            }
            let is_jsonb = self.is_field_jsonb(root, parts[0].name());
            return Some(JsonArraySource {
                root: root_node,
                parts,
                root_is_column: false,
                is_jsonb,
            });
        }
        None
    }

    /// Writes a JSON array: as JSON with `as_json`, as text otherwise.
    pub(super) fn write_json_array(&mut self, src: &JsonArraySource<'_>, as_json: bool) -> R {
        if !src.root_is_column {
            self.validate_field_in_schema(
                ast::ident(src.root).unwrap_or_default(),
                src.parts[0].name(),
            )?;
        }
        self.deeper(|c| c.emit_json_path(src.root, &src.parts, src.root_is_column, as_json))
    }

    /// A list read from a JSON key, NULL where the key is missing; not a JSON
    /// column itself. Returns it and the number of keys read.
    pub(super) fn json_key_list<'e>(
        &self,
        e: &'e IdedExpr,
    ) -> Option<(JsonArraySource<'e>, usize)> {
        let src = self.json_array_source(e, false)?;
        let steps = if src.root_is_column {
            src.parts.len()
        } else {
            src.parts.len() - 1
        };
        // A dyn variable is NULL where the row has no list, as a key is.
        (steps >= 1 || src.parts.is_empty()).then_some((src, steps))
    }

    /// A JSON column declared repeated, `table.col` itself: NULL where the
    /// row has no list (SPEC.md, "NULL list columns").
    pub(super) fn repeated_json_column<'e>(&self, e: &'e IdedExpr) -> Option<JsonArraySource<'e>> {
        self.json_array_source(e, true)
            .filter(|src| !src.root_is_column && src.parts.len() == 1)
    }

    /// `<list> IS NOT NULL` for a list from [`Converter::json_key_list`]; a
    /// single step in parentheses where the dialect needs it (DuckDB).
    pub(super) fn write_json_key_list_guard(
        &mut self,
        src: &JsonArraySource<'_>,
        steps: usize,
    ) -> R {
        let parens = steps == 1 && self.d.json_comparison_operand_needs_parentheses();
        if parens {
            self.w("(");
        }
        self.write_json_array(src, true)?;
        if parens {
            self.w(")");
        }
        self.w(" IS NOT NULL");
        Ok(())
    }

    /// For `x in <JSON array>`: writes the dialect's JSON membership and
    /// returns true, or returns false if `rhs` is not a JSON array.
    ///
    /// Below the top a list read from a JSON key is NULL where the key is
    /// missing, and the membership is guarded (SPEC.md, "Missing keys and
    /// JSON null"), unless the dialect's form is NULL-safe already.
    pub(super) fn visit_in_json_array(
        &mut self,
        lhs: &IdedExpr,
        rhs: &IdedExpr,
        top: bool,
    ) -> Result<bool, crate::Error> {
        let list_variable = self.is_json_list_variable(rhs);
        let (obj, field) = match ast::select(rhs) {
            Some(x) => x,
            None if list_variable => (rhs, ""),
            None => return Ok(false),
        };
        let Some(table) = self.root_ident(obj) else {
            return Ok(false);
        };
        let d = self.d;
        let json_elem = self.is_json_value(lhs);
        let json_variable = list_variable || self.is_json_variable_root(Some(table));
        let json_func = if json_variable {
            None
        } else {
            if self.is_comprehension_var(table) {
                return Ok(false);
            }
            let first = first_field(obj, field);
            if !self.is_field_json(table, first) {
                return Ok(false);
            }
            Some(if self.is_field_jsonb(table, first) {
                "jsonb_array_elements_text"
            } else {
                "json_array_elements_text"
            })
        };
        let bare_root = ast::ident(obj).is_some();
        // A JSON list of numbers is a native array of its type (SPEC.md,
        // "JSON lists", "JSON lists of numbers").
        let number = self.json_number_list_type(rhs);
        let mut write_elem =
            |c: &mut Converter| c.write_comparison_operand(lhs, rhs, false, Some(op::IN), false);
        // A list inside a JSON value is extracted as JSON, not text.
        let mut write_array = |c: &mut Converter| {
            if !json_variable && bare_root {
                return c.visit(rhs);
            }
            c.deeper(|c| {
                let (root_node, parts) = collect_json_chain(rhs);
                let root_is_column = c.is_json_variable_root(ast::ident(root_node));
                c.emit_json_path(root_node, &parts, root_is_column, true)
            })
        };
        let mut write_form = |c: &mut Converter| -> R {
            match (json_variable, json_elem) {
                (_, true) => d.write_json_value_in_json_array(
                    c,
                    json_func,
                    &mut write_elem,
                    &mut write_array,
                ),
                (true, false) => match number.as_deref() {
                    Some(t) if d.has_typed_json_arrays() => {
                        d.write_array_membership(c, &mut write_elem, &mut |c: &mut Converter| {
                            d.write_typed_json_array(c, &mut write_array, true, t)
                        })
                    }
                    _ => d.write_nested_json_array_membership(c, &mut write_elem, &mut write_array),
                },
                (false, false) => d.write_json_array_membership(
                    c,
                    json_func.unwrap_or_default(),
                    &mut write_elem,
                    &mut write_array,
                ),
            }
        };
        let key_list = self.json_key_list(rhs);
        match key_list {
            Some((src, steps)) if !top && !d.json_array_membership_is_null_safe() => {
                self.w("CASE WHEN ");
                if json_elem {
                    self.write_comparison_operand(lhs, rhs, false, Some(op::IN), false)?;
                    self.w(" IS NOT NULL AND ");
                }
                self.write_json_key_list_guard(&src, steps)?;
                self.w(" THEN ");
                if d.json_array_membership_needs_coalesce() {
                    self.w("COALESCE(");
                    write_form(self)?;
                    self.w(", FALSE)");
                } else {
                    write_form(self)?;
                }
                self.w(" END");
            }
            // A repeated JSON column below the top, where the dialect's
            // form is false for a NULL list.
            None if !top
                && !d.json_column_membership_is_null_safe()
                && self.repeated_json_column(rhs).is_some() =>
            {
                self.w("CASE WHEN ");
                self.visit(rhs)?;
                self.w(" IS NOT NULL THEN ");
                write_form(self)?;
                self.w(" END");
            }
            _ => write_form(self)?,
        }
        Ok(true)
    }
}
