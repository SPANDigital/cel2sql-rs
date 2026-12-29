//! Table schemas: what cel2sql knows about columns, in place of a type checker.
//!
//! cel2sql does not type-check CEL. Where the SQL for a column depends on its
//! type (a JSON column, a native array, a boolean or bytes column), a
//! [`Schema`] says so.

/// One field (column) of a table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldSchema {
    /// The column name.
    pub name: String,
    /// The SQL (or neutral) type name, such as `text`, `bool`, `bytes`,
    /// `jsonb` or `date`. `bool`/`boolean` make a column a predicate, the
    /// bytes types make `size()` count bytes, and `date`, `datetime` and
    /// `time` select the date arithmetic of those types.
    pub type_name: String,
    /// The column is a list (a native array, or a JSON array with `is_json`).
    pub repeated: bool,
    /// Array dimensions, for a multi-dimensional native array (0 means 1).
    pub dimensions: u32,
    /// The fields of an object column, or of one element of a repeated one.
    pub schema: Vec<FieldSchema>,
    /// The column holds JSON.
    pub is_json: bool,
    /// On PostgreSQL, the JSON column is `jsonb` rather than `json`.
    pub is_jsonb: bool,
    /// The type of one element of a repeated column: `text`, `json`, `jsonb`
    /// or `nested`; empty where unknown.
    pub element_type: String,
}

impl FieldSchema {
    /// A field with this name and type and nothing else set.
    pub fn new(name: impl Into<String>, type_name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            type_name: type_name.into(),
            ..Self::default()
        }
    }

    /// Marks the field repeated (a list).
    pub fn repeated(mut self) -> Self {
        self.repeated = true;
        self
    }

    /// Marks the field a JSON column; `jsonb` for PostgreSQL `jsonb`.
    pub fn json(mut self, jsonb: bool) -> Self {
        self.is_json = true;
        self.is_jsonb = jsonb;
        self
    }

    /// Sets the element type of a repeated field.
    pub fn element_type(mut self, element_type: impl Into<String>) -> Self {
        self.element_type = element_type.into();
        self
    }

    /// Sets the fields of an object field.
    pub fn with_schema(mut self, fields: Vec<FieldSchema>) -> Self {
        self.schema = fields;
        self
    }

    /// The declared type, trimmed and in lower case.
    pub(crate) fn type_lower(&self) -> String {
        self.type_name.trim().to_ascii_lowercase()
    }
}

/// Whether a declared type name is of the text family, a CEL `string`
/// (SPEC.md, "Addition and concatenation", "Columns of the text family"):
/// compared without regard to case, with any argument in parentheses
/// (`varchar(255)`) ignored. An empty name is not.
pub(crate) fn is_text_type(type_name: &str) -> bool {
    let t = type_name.trim().to_ascii_lowercase();
    let base = t.split('(').next().unwrap_or_default();
    let base = base.split_whitespace().collect::<Vec<_>>().join(" ");
    matches!(
        base.as_str(),
        "string"
            | "text"
            | "varchar"
            | "char"
            | "character"
            | "character varying"
            | "bpchar"
            | "tinytext"
            | "mediumtext"
            | "longtext"
            | "keyword"
    )
}

/// The fields of one table, looked up by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schema {
    fields: Vec<FieldSchema>,
}

impl Schema {
    /// A schema of these fields.
    pub fn new(fields: Vec<FieldSchema>) -> Self {
        Self { fields }
    }

    /// The fields, in the order given.
    pub fn fields(&self) -> &[FieldSchema] {
        &self.fields
    }

    /// The field of this name.
    pub fn find_field(&self, name: &str) -> Option<&FieldSchema> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The number of fields.
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// Whether the schema has no fields.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}
