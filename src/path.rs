//! Steps of a JSON path: keys and list indexes (SPEC.md, "JSON key chains").
//!
//! A list index is its own variant and is never encoded as text, so no key
//! can pass for one. A key reaches SQL text only after it is checked as a
//! plain name (`SqlDialect::validate_key_name`); a literal index is a number
//! from 0 to 2^31 - 1, written as its digits; a computed index is an
//! expression, written as the int `K` of SPEC.md ("Computed list indexes",
//! "An index into a JSON list"); and a literal index that reads nothing
//! makes the whole read `NULL` (SPEC.md, "List indexes that read nothing").

use cel::IdedExpr;

use crate::converter::Converter;
use crate::dialect::R;

/// One step of a JSON path.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step<'e> {
    /// A key of an object: a field, or an index by a string literal.
    Key(String),
    /// A list index by a literal from 0 to 2^31 - 1 (`tree.rows[0].a`,
    /// `[1u]`, `[1.0]`).
    Index(u32),
    /// A list index computed at run time (`tree.rows[tree.n]`), written as
    /// the checked int `K`.
    Computed(&'e IdedExpr),
    /// A literal list index that reads nothing: negative, a fraction, or
    /// 2^31 or more. Every read through it is `NULL`.
    Nothing,
}

impl Step<'_> {
    /// The key, or `None` for a list index.
    pub(crate) fn key(&self) -> Option<&str> {
        match self {
            Step::Key(k) => Some(k),
            _ => None,
        }
    }

    /// The key, or `""` for a list index: for a lookup by name (a schema
    /// field), which no index matches.
    pub(crate) fn name(&self) -> &str {
        self.key().unwrap_or("")
    }

    /// Whether the step is a list index of any kind.
    pub(crate) fn is_index(&self) -> bool {
        !matches!(self, Step::Key(_))
    }
}

/// Whether a path holds a list index.
pub(crate) fn has_index(steps: &[Step]) -> bool {
    steps.iter().any(Step::is_index)
}

/// Whether a path holds a computed list index.
pub(crate) fn has_computed(steps: &[Step]) -> bool {
    steps.iter().any(|s| matches!(s, Step::Computed(_)))
}

/// Whether a path holds an index that reads nothing: every read through it
/// is `NULL`.
pub(crate) fn reads_nothing(steps: &[Step]) -> bool {
    steps.iter().any(|s| matches!(s, Step::Nothing))
}

/// How a dialect joins the pieces of a path string around a computed index.
#[derive(Clone, Copy)]
pub(crate) enum Concat {
    /// `'$.rows[' || (K) || '].a'` (SQLite, DuckDB).
    Pipes,
    /// `name('$.rows[', K, '].a')` (MySQL's `CONCAT`, Spark's `concat`).
    Function(&'static str),
}

/// `'` doubled, for a key inside a string literal.
pub(crate) fn double_quotes(key: &str) -> String {
    key.replace('\'', "''")
}

/// A path string: `$`, then each step (`$.rows[0].a`), each key escaped by
/// `escape`, as one string literal; around a computed index the literal
/// pieces are joined with `K` as `concat` says. A path that reads nothing
/// has no string; its read is `NULL`, and it is never written.
pub(crate) fn write_path(
    c: &mut Converter,
    steps: &[Step],
    escape: fn(&str) -> String,
    concat: Concat,
) -> R {
    let mut pieces: Vec<Result<String, &IdedExpr>> = Vec::new();
    let mut text = String::from("$");
    for step in steps {
        match step {
            Step::Key(k) => {
                text.push('.');
                text.push_str(&escape(k));
            }
            Step::Index(i) => text.push_str(&format!("[{i}]")),
            Step::Computed(e) => {
                text.push('[');
                pieces.push(Ok(std::mem::replace(&mut text, "]".to_string())));
                pieces.push(Err(e));
            }
            Step::Nothing => {
                return Err(crate::Error::InvalidArguments(
                    "a list index that reads nothing has no path".into(),
                ));
            }
        }
    }
    if pieces.is_empty() {
        c.w(&format!("'{text}'"));
        return Ok(());
    }
    pieces.push(Ok(text));
    if let Concat::Function(name) = concat {
        c.w(name);
        c.w("(");
    }
    for (n, piece) in pieces.iter().enumerate() {
        if n > 0 {
            c.w(match concat {
                Concat::Pipes => " || ",
                Concat::Function(_) => ", ",
            });
        }
        match piece {
            Ok(text) => c.w(&format!("'{text}'")),
            Err(e) => match concat {
                Concat::Pipes => {
                    c.w("(");
                    c.write_computed_index(e)?;
                    c.w(")");
                }
                Concat::Function(_) => c.write_computed_index(e)?,
            },
        }
    }
    if let Concat::Function(_) = concat {
        c.w(")");
    }
    Ok(())
}

/// [`write_path`] with each `'` of a key doubled.
pub(crate) fn write_quoted_path(c: &mut Converter, steps: &[Step], concat: Concat) -> R {
    write_path(c, steps, double_quotes, concat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_tell_keys_from_indexes_by_type() {
        let steps = [
            Step::Key("rows".into()),
            Step::Index(0),
            Step::Key("a'b".into()),
        ];
        assert!(has_index(&steps));
        assert!(!has_computed(&steps));
        assert!(!reads_nothing(&steps));
        assert_eq!(Step::Key("[0]".into()).key(), Some("[0]"));
        assert!(!Step::Key("[0]".into()).is_index());
        assert!(Step::Nothing.is_index());
        assert!(reads_nothing(&[Step::Key("a".into()), Step::Nothing]));
    }
}
