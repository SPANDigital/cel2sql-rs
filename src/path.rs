//! Steps of a JSON path: keys and list indexes (SPEC.md, "JSON key chains").
//!
//! A list index is its own variant and is never encoded as text, so no key
//! can pass for one. A key reaches SQL text only after it is checked as a
//! plain name (`SqlDialect::validate_key_name`); an index is a number from
//! 0 to 2^31 - 1, written as its digits.

/// One step of a JSON path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// A key of an object: a field, or an index by a string literal.
    Key(String),
    /// A list index by an int literal between keys (`tree.rows[0].a`).
    Index(u32),
}

impl Step {
    /// The key, or `None` for a list index.
    pub(crate) fn key(&self) -> Option<&str> {
        match self {
            Step::Key(k) => Some(k),
            Step::Index(_) => None,
        }
    }

    /// The key, or `""` for a list index: for a lookup by name (a schema
    /// field), which no index matches.
    pub(crate) fn name(&self) -> &str {
        self.key().unwrap_or("")
    }

    /// Whether the step is a list index.
    pub(crate) fn is_index(&self) -> bool {
        matches!(self, Step::Index(_))
    }
}

/// Whether a path holds a list index.
pub(crate) fn has_index(steps: &[Step]) -> bool {
    steps.iter().any(Step::is_index)
}

/// One step of a path string: `.key`, each `'` doubled, or `[i]`.
pub(crate) fn step_path(step: &Step) -> String {
    match step {
        Step::Key(k) => format!(".{}", k.replace('\'', "''")),
        Step::Index(i) => format!("[{i}]"),
    }
}

/// A path string: `$`, then each step (`$.rows[0].a`).
pub(crate) fn json_dot_path(steps: &[Step]) -> String {
    let mut path = String::from("$");
    for s in steps {
        path.push_str(&step_path(s));
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_write_indexes_as_numbers_and_quote_keys() {
        let steps = [
            Step::Key("rows".into()),
            Step::Index(0),
            Step::Key("a'b".into()),
        ];
        assert_eq!(json_dot_path(&steps), "$.rows[0].a''b");
        assert!(has_index(&steps));
        assert_eq!(Step::Key("[0]".into()).key(), Some("[0]"));
        assert!(!Step::Key("[0]".into()).is_index());
    }
}
