//! What an expression is, without a type checker.
//!
//! An expression's type is known only from its shape (a literal, an operator
//! or function whose result type is fixed) or from a schema that declares the
//! field's type. Anything else (a bare identifier with no schema, a JSON
//! value, a conditional over unknowns) is not recognised, and gets the
//! ordinary form.

use cel::IdedExpr;
use cel::common::ast::LiteralValue;

use super::{Converter, first_field, is_comparison};
use crate::ast::{self, op};
use crate::schema::FieldSchema;

const BOOL_METHODS: &[&str] = &["startsWith", "endsWith", "contains", "matches"];
const BOOL_FUNCTIONS: &[&str] = &["bool", "matches"];
const BOOL_TYPE_NAMES: &[&str] = &["bool", "boolean"];
const BYTES_TYPE_NAMES: &[&str] = &["bytes", "bytea", "blob", "binary", "varbinary"];
const INT_TYPE_NAMES: &[&str] = &[
    "int", "integer", "bigint", "smallint", "tinyint", "int64", "int32", "uint", "long",
];

impl Converter {
    /// The declared type, lower-cased, of `ident` or `table.field`.
    pub(super) fn declared_type(&self, e: &IdedExpr) -> Option<String> {
        if let Some(name) = ast::ident(e) {
            if self.is_comprehension_var(name) {
                return None;
            }
            return self.find_any_field(name).map(FieldSchema::type_lower);
        }
        if let Some((obj, field)) = ast::select(e) {
            let table = ast::ident(obj)?;
            if self.is_comprehension_var(table) {
                return None;
            }
            let found = self.schema(table)?.find_field(field)?;
            if !found.repeated {
                return Some(found.type_lower());
            }
        }
        None
    }

    /// Whether `e` is a column declared with a number type, an int or a
    /// double family name.
    pub(super) fn is_number_column(&self, e: &IdedExpr) -> bool {
        self.declared_type(e).is_some_and(|t| {
            INT_TYPE_NAMES.contains(&t.as_str())
                || matches!(
                    t.as_str(),
                    "double"
                        | "double precision"
                        | "float"
                        | "float4"
                        | "float8"
                        | "float64"
                        | "real"
                        | "numeric"
                        | "decimal"
                )
        })
    }

    /// The value of `e` if it is the same whatever the row: a boolean
    /// literal, `x in []`, or `exists()`/`exists_one()`/`all()` over `[]`
    /// (SPEC.md, "Empty lists").
    pub(super) fn constant_condition(&self, e: &IdedExpr) -> Option<bool> {
        if let Some(b) = ast::bool_literal(e) {
            return Some(b);
        }
        if let Some((_, rhs)) = ast::binary(e, op::IN) {
            return ast::is_empty_list(rhs).then_some(false);
        }
        let comp = ast::comprehension(e)?;
        if ast::is_empty_list(comp.range) {
            return comp.kind.empty_value();
        }
        None
    }

    /// `x in []` where `x` is a JSON value that may be missing: a constant
    /// at the top only (SPEC.md, "Missing keys and JSON null").
    pub(super) fn is_json_value_in_empty_list(&self, e: &IdedExpr) -> bool {
        matches!(ast::binary(e, op::IN), Some((lhs, rhs)) if ast::is_empty_list(rhs) && self.is_json_value(lhs))
    }

    /// Whether `e` is a column reference declared boolean.
    pub(super) fn is_boolean_field(&self, e: &IdedExpr) -> bool {
        if ast::ident(e).is_none() && ast::select(e).is_none() {
            return false;
        }
        let declared = self.declared_type(e).or_else(|| {
            ast::select(e)
                .and_then(|_| self.object_path_field(e))
                .filter(|f| !f.repeated)
                .map(FieldSchema::type_lower)
        });
        declared.is_some_and(|t| BOOL_TYPE_NAMES.contains(&t.as_str()))
    }

    /// The field that `table.a.b...` names through object fields of a schema,
    /// or `v.a.b...` for an iteration variable over a repeated field whose
    /// schema describes one element. Only the last step may be repeated.
    pub(super) fn object_path_field(&self, e: &IdedExpr) -> Option<&FieldSchema> {
        let mut names = Vec::new();
        let mut cur = e;
        while let Some((operand, field)) = ast::select(cur) {
            names.push(field);
            cur = operand;
        }
        let root = ast::ident(cur)?;
        if names.is_empty() {
            return None;
        }
        let mut fields: &[FieldSchema] = if self.is_comprehension_var(root) {
            self.iter_var_fields.get(root)?
        } else {
            if self.is_json_variable_root(Some(root)) {
                return None;
            }
            self.schema(root)?.fields()
        };
        names.reverse();
        let mut found = None;
        for (i, name) in names.iter().enumerate() {
            let f = fields.iter().find(|f| f.name == *name)?;
            if f.is_json || f.is_jsonb || (f.repeated && i != names.len() - 1) {
                return None;
            }
            fields = &f.schema;
            found = Some(f);
        }
        found
    }

    /// Whether `e` is known to be boolean.
    pub(super) fn is_bool_expression(&self, e: &IdedExpr) -> bool {
        if let Some(l) = ast::literal(e) {
            return matches!(l, LiteralValue::Boolean(_));
        }
        if ast::has_test(e).is_some() {
            return true;
        }
        if let Some(comp) = ast::comprehension(e) {
            return !comp.kind.gives_list();
        }
        if let Some((f, target, args)) = ast::call(e) {
            if target.is_some() {
                return BOOL_METHODS.contains(&f);
            }
            match (f, args) {
                (op::LOGICAL_AND | op::LOGICAL_OR | op::IN, [_, _]) => return true,
                (f, [_, _]) if is_comparison(f) => return true,
                (op::CONDITIONAL, [_, a, b]) => {
                    return self.is_bool_expression(a) && self.is_bool_expression(b);
                }
                (op::LOGICAL_NOT, [_]) => return true,
                (f, _) if ast::precedence(f) == 0 => return BOOL_FUNCTIONS.contains(&f),
                _ => return false,
            }
        }
        self.declared_type(e)
            .is_some_and(|t| BOOL_TYPE_NAMES.contains(&t.as_str()))
    }

    /// A boolean expression that is not a column: NULL only where CEL fails
    /// (SPEC.md, "Comparisons with true and false").
    pub(super) fn is_condition_expression(&self, e: &IdedExpr) -> bool {
        if ast::literal(e).is_some() || ast::ident(e).is_some() || ast::select(e).is_some() {
            return false;
        }
        self.is_bool_expression(e)
    }

    /// Whether `e` is known to be a bytes value.
    pub(super) fn is_bytes_expression(&self, e: &IdedExpr) -> bool {
        if let Some(l) = ast::literal(e) {
            return matches!(l, LiteralValue::Bytes(_));
        }
        if let Some((f, _)) = ast::function(e) {
            return f == "bytes";
        }
        self.declared_type(e)
            .is_some_and(|t| BYTES_TYPE_NAMES.contains(&t.as_str()))
    }

    /// Whether `e` is known to be an integer: an int or uint literal,
    /// `int(x)`, `uint(x)`, `size(x)`, `x.size()`, a timestamp accessor
    /// (`x.getSeconds()`, ...), a column declared with an integer type, a
    /// negation of one, `*`, `/`, `%`, `+` or `-` of two, or a conditional
    /// whose two branches are, or a value of a JSON variable whose values are
    /// ints. Memoized, so that asking at every level of nested arithmetic
    /// stays linear.
    pub(super) fn is_int_expression(&self, e: &IdedExpr) -> bool {
        let key = (e.id, self.comprehension_vars.len());
        if let Some(&found) = self.int_memo.borrow().get(&key) {
            return found;
        }
        let found = self.infer_int(e);
        self.int_memo.borrow_mut().insert(key, found);
        found
    }

    /// [`Converter::is_int_expression`], uncached.
    fn infer_int(&self, e: &IdedExpr) -> bool {
        if let Some(l) = ast::literal(e) {
            return matches!(l, LiteralValue::Int(_) | LiteralValue::UInt(_));
        }
        if let Some(x) = ast::unary(e, op::NEGATE) {
            return self.is_int_expression(x);
        }
        if let Some((op::CONDITIONAL, None, [_, a, b])) = ast::call(e) {
            return self.is_int_expression(a) && self.is_int_expression(b);
        }
        for f in [op::MULTIPLY, op::DIVIDE, op::MODULO, op::ADD, op::SUBTRACT] {
            if let Some((l, r)) = ast::binary(e, f) {
                return self.is_int_expression(l) && self.is_int_expression(r);
            }
        }
        if let Some((f, [_])) = ast::function(e) {
            return matches!(f, "int" | "uint" | "size");
        }
        if let Some((m, _, _)) = ast::method(e) {
            return m == "size" || super::timestamps::accessor_part(m).is_some();
        }
        if self.is_json_int_access(e) {
            return true;
        }
        self.declared_type(e)
            .is_some_and(|t| INT_TYPE_NAMES.contains(&t.as_str()))
    }

    /// Whether `e` is a value whose NULL is CEL's `null` (SPEC.md, "NULL
    /// columns"): a column that is not JSON and not a list, or the iteration
    /// variable of a comprehension over a list of scalars.
    pub(super) fn is_null_column(&self, e: &IdedExpr) -> bool {
        if let Some(name) = ast::ident(e) {
            if self.is_comprehension_var(name) {
                return !self.json_element_vars.contains_key(name)
                    && !self.iter_var_fields.contains_key(name);
            }
            if self.is_json_variable_name(name) {
                return false;
            }
            return match self.find_any_field(name) {
                Some(f) => !(f.is_json || f.is_jsonb || f.repeated),
                None => true,
            };
        }
        let Some((obj, field)) = ast::select(e) else {
            return false;
        };
        let mut cur = obj;
        while let Some((operand, _)) = ast::select(cur) {
            cur = operand;
        }
        let Some(root) = ast::ident(cur) else {
            return false;
        };
        if self.is_comprehension_var(root) || self.is_json_variable_root(Some(root)) {
            return false;
        }
        if self.is_field_json(root, first_field(obj, field)) {
            return false;
        }
        if self.schema(root).is_none() {
            return true;
        }
        self.object_path_field(e).is_some_and(|f| !f.repeated)
    }

    /// Whether a comparison of `lhs` and `rhs` is written null-safe: one is a
    /// column and the other a literal (not `null` or a boolean) or a column,
    /// or one is the element of a Spark `exists()` away from the top and the
    /// other anything but `null` or a boolean.
    pub(super) fn null_safe_operands(&self, lhs: &IdedExpr, rhs: &IdedExpr) -> bool {
        let is_literal = |e: &IdedExpr| matches!(ast::literal(e), Some(l) if !matches!(l, LiteralValue::Null | LiteralValue::Boolean(_)));
        let lhs_col = self.is_null_column(lhs);
        let rhs_col = self.is_null_column(rhs);
        (lhs_col && (rhs_col || is_literal(rhs))) || (rhs_col && is_literal(lhs))
    }

    /// On Spark, for a comparison of `lhs` and `rhs` one of which is an
    /// element (the iteration variable of any lambda around it, over a list
    /// of scalars or of lists), the other operand; if both are, `rhs`.
    /// `None` where the other is `null` or a boolean.
    pub(super) fn lambda_element_other<'e>(
        &self,
        lhs: &'e IdedExpr,
        rhs: &'e IdedExpr,
    ) -> Option<&'e IdedExpr> {
        let is_null_or_bool = |e: &IdedExpr| {
            matches!(
                ast::literal(e),
                Some(LiteralValue::Null | LiteralValue::Boolean(_))
            )
        };
        let other = if self.is_lambda_element(lhs) {
            rhs
        } else if self.is_lambda_element(rhs) {
            lhs
        } else {
            return None;
        };
        (!is_null_or_bool(other)).then_some(other)
    }

    fn is_lambda_element(&self, e: &IdedExpr) -> bool {
        ast::ident(e).is_some_and(|name| self.lambda_bindings.iter().any(|(v, _)| v == name))
            && self.is_null_column(e)
    }

    /// Whether the lambda being written is in null-safe scope: the predicate
    /// of an `exists()` away from the top or of a `forall()`, or any lambda
    /// inside one (SPEC.md, "Comprehensions on Spark").
    pub(super) fn in_null_safe_scope(&self) -> bool {
        self.lambda_bindings.last().is_some_and(|(_, scope)| *scope)
    }

    /// Whether `e` is a column of a native list type (SPEC.md, "NULL list
    /// columns"): declared repeated and not JSON.
    pub(super) fn is_native_list_column(&self, e: &IdedExpr) -> bool {
        let found = if let Some(name) = ast::ident(e) {
            if self.is_comprehension_var(name) || self.is_json_variable_name(name) {
                return false;
            }
            self.find_any_field(name)
        } else if ast::select(e).is_some() {
            self.object_path_field(e)
        } else {
            None
        };
        found.is_some_and(|f| f.repeated && !(f.is_json || f.is_jsonb))
    }

    /// Whether `e` is a column whose elements are lists (SPEC.md, "Lists of
    /// lists"): declared repeated with a list element type, or with more
    /// than one dimension.
    pub(super) fn is_list_of_lists_column(&self, e: &IdedExpr) -> bool {
        if !self.is_native_list_column(e) {
            return false;
        }
        let found = match ast::ident(e) {
            Some(name) => self.find_any_field(name),
            None => self.object_path_field(e),
        };
        found.is_some_and(|f| {
            f.dimensions > 1
                || f.element_type
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("list<")
        })
    }

    pub(super) fn is_field_array(&self, table: &str, field: &str) -> bool {
        self.schema(table)
            .and_then(|s| s.find_field(field))
            .is_some_and(|f| f.repeated)
    }

    /// Whether `e` gives a list: a list literal, a concatenation with one, a
    /// conditional with a list branch, a `split()`, `map()` or `filter()`, or
    /// a field declared repeated.
    pub(super) fn is_array_expression(&self, e: &IdedExpr) -> bool {
        if ast::list(e).is_some() {
            return true;
        }
        if let Some((l, r)) = ast::binary(e, op::ADD) {
            return self.is_array_expression(l) || self.is_array_expression(r);
        }
        if let Some((op::CONDITIONAL, None, [_, a, b])) = ast::call(e) {
            return self.is_array_expression(a) || self.is_array_expression(b);
        }
        if let Some((m, _, _)) = ast::method(e) {
            return m == "split";
        }
        if let Some(comp) = ast::comprehension(e) {
            return comp.kind.gives_list();
        }
        if let Some((obj, field)) = ast::select(e) {
            if let Some(table) = self.root_ident(obj) {
                if self.is_field_array(table, field) {
                    return true;
                }
            }
        }
        if let Some(name) = ast::ident(e) {
            if self.is_comprehension_var(name) {
                return false;
            }
            return self
                .opts
                .schemas
                .iter()
                .any(|(_, s)| s.find_field(name).is_some_and(|f| f.repeated));
        }
        false
    }

    /// Whether `e` is `s.split(d, n)` written as a `CASE` expression here.
    pub(super) fn split_with_case_limit(&self, e: &IdedExpr) -> bool {
        match ast::method(e) {
            Some(("split", _, [_, limit])) => match ast::int_literal(limit) {
                Some(n) => self.d.split_with_limit_is_case(n),
                None => false,
            },
            _ => false,
        }
    }
}
