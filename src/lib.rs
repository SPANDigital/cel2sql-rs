//! Convert [CEL](https://cel.dev) (Common Expression Language) expressions to
//! SQL `WHERE` conditions.
//!
//! ```
//! use cel2sql::{convert, convert_parameterized, Options, Value};
//!
//! let sql = convert(r#"name == "Alice" && age >= 18"#, &Options::new()).unwrap();
//! assert_eq!(sql, "name = 'Alice' AND age >= 18");
//!
//! let converted = convert_parameterized(r#"name == "Alice""#, &Options::new()).unwrap();
//! assert_eq!(converted.sql, "name = $1");
//! assert_eq!(converted.params, vec![Value::String("Alice".into())]);
//! ```
//!
//! cel2sql parses CEL and does not type-check it. What a type checker would
//! say about a column (that it holds JSON, is an array, is a boolean) comes
//! from the [`Schema`]s and JSON variables given in [`Options`].
//!
//! This is the Rust implementation of cel2sql; the Go library is the
//! original. Every implementation is held to the shared conformance suite,
//! <https://github.com/SPANDigital/cel2sql-conformance>.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod ast;
mod converter;
mod dialect;
mod error;
#[cfg(feature = "opensearch-mapping")]
pub mod opensearch_mapping;
mod path;
mod re2;
mod reserved;
mod schema;
mod util;

pub use error::Error;
pub use schema::{FieldSchema, Schema};

/// The default limit on how deeply the expression may nest.
pub const DEFAULT_MAX_DEPTH: usize = 100;
/// The default limit on the length of the generated SQL, in bytes.
pub const DEFAULT_MAX_OUTPUT_LENGTH: usize = 50_000;

/// The SQL dialect to generate: the seven dialects of the cel2sql family.
///
/// A feature a dialect has no faithful form for fails with
/// [`Error::UnsupportedDialectFeature`] rather than giving SQL that would
/// select other rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Dialect {
    /// PostgreSQL (16 and later), with `$1` placeholders.
    #[default]
    PostgreSql,
    /// MySQL (8.0 and later), with `?` placeholders. Lists are JSON arrays.
    MySql,
    /// SQLite (3.38 and later), with `?` placeholders. Lists are JSON text.
    Sqlite,
    /// DuckDB (1.4 to 2.0), with `$1` placeholders and native lists.
    DuckDb,
    /// BigQuery (GoogleSQL), with `@p1` placeholders and native arrays.
    BigQuery,
    /// Apache Spark SQL (3.x and 4.x), with `?` placeholders and native arrays.
    Spark,
    /// OpenSearch SQL (the SQL plugin of OpenSearch 3.x), with `?`
    /// placeholders. `NOT` is pushed down to the leaves of its operand, and
    /// `exists()` is a predicate on a multi-valued or nested field.
    OpenSearch,
}

impl Dialect {
    /// Every implemented dialect.
    pub const ALL: &'static [Dialect] = &[
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
        Dialect::OpenSearch,
    ];

    /// The dialect's name in the conformance suite: `postgresql`, `mysql`,
    /// `sqlite`, `duckdb`, `bigquery`, `spark` or `opensearch`.
    pub fn name(self) -> &'static str {
        match self {
            Dialect::PostgreSql => "postgresql",
            Dialect::MySql => "mysql",
            Dialect::BigQuery => "bigquery",
            Dialect::Spark => "spark",
            Dialect::OpenSearch => "opensearch",
            Dialect::DuckDb => "duckdb",
            Dialect::Sqlite => "sqlite",
        }
    }

    /// The dialect of this suite name, if it is implemented.
    pub fn from_name(name: &str) -> Option<Dialect> {
        Dialect::ALL.iter().copied().find(|d| d.name() == name)
    }

    pub(crate) fn sql(self) -> &'static dyn dialect::SqlDialect {
        match self {
            Dialect::PostgreSql => &dialect::postgres::Postgres,
            Dialect::MySql => &dialect::mysql::MySql,
            Dialect::BigQuery => &dialect::bigquery::BigQuery,
            Dialect::Spark => &dialect::spark::Spark,
            Dialect::OpenSearch => &dialect::opensearch::OpenSearch,
            Dialect::DuckDb => &dialect::duckdb::DuckDb,
            Dialect::Sqlite => &dialect::sqlite::Sqlite,
        }
    }
}

/// A value bound to a placeholder of a parameterized conversion.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A boolean.
    Bool(bool),
    /// A signed integer (CEL `int`).
    Int(i64),
    /// An unsigned integer (CEL `uint`).
    Uint(u64),
    /// A double.
    Double(f64),
    /// A string.
    String(String),
    /// A byte string.
    Bytes(Vec<u8>),
}

/// The result of [`convert_parameterized`]: SQL with placeholders, and the
/// values to bind to them, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct Converted {
    /// The SQL condition, with the dialect's placeholders.
    pub sql: String,
    /// The value of each placeholder, the first one first.
    pub params: Vec<Value>,
}

/// How to convert: the dialect, what is known about the columns, and limits.
///
/// ```
/// use cel2sql::{Dialect, FieldSchema, Options, Schema};
///
/// let options = Options::new()
///     .dialect(Dialect::PostgreSql)
///     .schema("product", Schema::new(vec![FieldSchema::new("metadata", "jsonb").json(true)]))
///     .json_variable("page", Some("string"));
/// assert_eq!(
///     cel2sql::convert(r#"product.metadata.brand == "Acme""#, &options).unwrap(),
///     "product.metadata->>'brand' = 'Acme'"
/// );
/// ```
#[derive(Clone, Debug)]
pub struct Options {
    pub(crate) dialect: Dialect,
    pub(crate) schemas: Vec<(String, Schema)>,
    pub(crate) json_variables: Vec<(String, Option<String>)>,
    pub(crate) column_aliases: Vec<(String, String)>,
    pub(crate) variables: Vec<String>,
    pub(crate) max_depth: usize,
    pub(crate) max_output_length: usize,
    pub(crate) param_start_index: usize,
    pub(crate) validate_schema: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dialect: Dialect::default(),
            schemas: Vec::new(),
            json_variables: Vec::new(),
            column_aliases: Vec::new(),
            variables: Vec::new(),
            max_depth: DEFAULT_MAX_DEPTH,
            max_output_length: DEFAULT_MAX_OUTPUT_LENGTH,
            param_start_index: 1,
            validate_schema: false,
        }
    }
}

impl Options {
    /// The default options: PostgreSQL, no schemas, the default limits.
    pub fn new() -> Self {
        Self::default()
    }

    /// The SQL dialect to generate.
    pub fn dialect(mut self, dialect: Dialect) -> Self {
        self.dialect = dialect;
        self
    }

    /// The schema of the table `name`. In `name.field`, `name` is looked up
    /// here; a bare identifier is looked up as a field of every schema.
    pub fn schema(mut self, name: impl Into<String>, schema: Schema) -> Self {
        let name = name.into();
        self.schemas.retain(|(n, _)| *n != name);
        self.schemas.push((name, schema));
        self
    }

    /// Several schemas at once, as [`Options::schema`].
    pub fn schemas<N: Into<String>>(
        mut self,
        schemas: impl IntoIterator<Item = (N, Schema)>,
    ) -> Self {
        for (name, schema) in schemas {
            self = self.schema(name, schema);
        }
        self
    }

    /// A CEL variable held in one JSON (PostgreSQL `jsonb`) column: field
    /// access on it reads JSON keys. `value_type` is the CEL type of its
    /// values (`map<string, V>` gives `V`), where known: a number type
    /// (`int`, `uint`, `double`) makes a value a number in SQL, and a list
    /// type (`list<string>`) makes `size()` count its elements.
    pub fn json_variable(mut self, name: impl Into<String>, value_type: Option<&str>) -> Self {
        let name = name.into();
        self.json_variables.retain(|(n, _)| *n != name);
        self.json_variables
            .push((name, value_type.map(|t| t.trim().to_string())));
        self
    }

    /// The names of the variables the CEL environment declares, whether or
    /// not the expression uses them. On PostgreSQL an iteration variable
    /// over a JSON list with one of these names, compared without regard to
    /// ASCII case, names its column too, `jsonb_array_elements_text(l) AS
    /// v(v)`, so that `v` is the element and not the outer column
    /// (conformance SPEC.md, "JSON lists"). JSON variables and enclosing
    /// iteration variables count without this. Where no names are given,
    /// the names the expression itself uses stand for them, not every field
    /// of the schemas (SPEC.md, "Environments", "Variable names"). Each call
    /// adds to the names.
    pub fn variables<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for name in names {
            let name = name.into();
            if !self.variables.contains(&name) {
                self.variables.push(name);
            }
        }
        self
    }

    /// Writes the column `column` wherever the CEL identifier `name` appears.
    pub fn column_alias(mut self, name: impl Into<String>, column: impl Into<String>) -> Self {
        let name = name.into();
        self.column_aliases.retain(|(n, _)| *n != name);
        self.column_aliases.push((name, column.into()));
        self
    }

    /// The deepest the expression may nest; 100 by default. Whatever this
    /// is, source text whose brackets nest more than 150 deep is refused
    /// with [`Error::LimitExceeded`] before it is parsed.
    pub fn max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// The longest the generated SQL may be, in bytes; 50,000 by default. In
    /// the parameterized conversion the bound string and bytes values count
    /// toward it, as their literals would inline.
    pub fn max_output_length(mut self, max_output_length: usize) -> Self {
        self.max_output_length = max_output_length;
        self
    }

    /// The number of the first placeholder of a parameterized conversion; 1
    /// by default, and never less than 1. Useful to embed the condition in a
    /// larger query that has placeholders of its own.
    pub fn param_start_index(mut self, index: usize) -> Self {
        self.param_start_index = index.max(1);
        self
    }

    /// Fails with [`Error::InvalidSchema`] when `table.field` names a table
    /// or field no schema declares.
    pub fn validate_schema(mut self, validate: bool) -> Self {
        self.validate_schema = validate;
        self
    }
}

/// The deepest the brackets (`(`, `[`, `{`) of the source text may nest;
/// deeper input is refused before it is parsed. An expression nested this
/// deeply passes the default depth limit anyway.
const MAX_SOURCE_NESTING: usize = 150;

/// The recursion limit given to the cel crate's parser.
const PARSER_RECURSION_LIMIT: u16 = 250;

/// The stack of the thread that parses deeply nested input.
///
/// The cel crate's parser recurses through a dozen grammar rules for each
/// bracket. Unoptimized, it takes about 180 KB of stack per bracket level
/// and up to about 30 MB for input within [`MAX_SOURCE_NESTING`] and its
/// own recursion limit; optimized, a tenth of that. On a 64-bit target the
/// stack is twice the most measured. A 32-bit target has less address space
/// to reserve, and smaller frames (half-width pointers and `usize`s), and
/// takes 32 MB. Where even that cannot be had, [`parse`] asks for no more
/// than the input needs ([`parser_stack_needed`]).
const PARSER_STACK_SIZE: usize = if cfg!(target_pointer_width = "64") {
    64 << 20
} else {
    32 << 20
};

/// Stack per bracket level of the source, unoptimized, with a margin; see
/// [`PARSER_STACK_SIZE`].
const PARSER_STACK_PER_LEVEL: usize = 200 << 10;

/// Stack per conditional of the source, unoptimized, with a margin.
const PARSER_STACK_PER_CONDITIONAL: usize = 12 << 10;

/// Stack the parser needs whatever the input, with a margin.
const PARSER_STACK_BASE: usize = 1 << 20;

/// The stack the parser needs for input `nesting` brackets deep with
/// `conditionals` conditionals, unoptimized, at most [`PARSER_STACK_SIZE`].
fn parser_stack_needed(nesting: usize, conditionals: usize) -> usize {
    PARSER_STACK_BASE
        .saturating_add(nesting.saturating_mul(PARSER_STACK_PER_LEVEL))
        .saturating_add(conditionals.saturating_mul(PARSER_STACK_PER_CONDITIONAL))
        .min(PARSER_STACK_SIZE)
}

/// Input at most this deeply bracketed, with at most
/// [`INLINE_MAX_CONDITIONALS`] conditionals, is parsed on the caller's
/// thread: under 1 MB of stack unoptimized, half a 2 MB thread's stack.
const INLINE_MAX_NESTING: usize = 3;

/// See [`INLINE_MAX_NESTING`]; a conditional takes about 10 KB unoptimized.
const INLINE_MAX_CONDITIONALS: usize = 16;

/// Parses `expr` as CEL, mapping a syntax error to [`Error::Parse`] and
/// input nested past what the parser takes to [`Error::LimitExceeded`].
///
/// Deeply nested input is parsed on a thread of its own with a stack of
/// [`PARSER_STACK_SIZE`], or where that cannot be had of what the input
/// needs, so that whatever the build profile and the caller's stack, the
/// parser never overflows it.
fn parse(expr: &str) -> Result<cel::IdedExpr, Error> {
    let (nesting, conditionals) = util::source_nesting(expr);
    if nesting > MAX_SOURCE_NESTING {
        return Err(Error::LimitExceeded(format!(
            "nesting depth {nesting} exceeds limit {MAX_SOURCE_NESTING}"
        )));
    }
    if nesting <= INLINE_MAX_NESTING && conditionals <= INLINE_MAX_CONDITIONALS {
        return parse_here(expr);
    }
    // The full stack first; where it cannot be had (a 32-bit target short
    // of address space, a constrained platform), only what this input needs.
    let needed = parser_stack_needed(nesting, conditionals);
    let mut sizes = vec![PARSER_STACK_SIZE];
    if needed < PARSER_STACK_SIZE {
        sizes.push(needed);
    }
    for size in sizes {
        let source = expr.to_string();
        let spawned = std::thread::Builder::new()
            .name("cel2sql-parser".into())
            .stack_size(size)
            .spawn(move || parse_here(&source));
        if let Ok(handle) = spawned {
            return handle
                .join()
                .unwrap_or_else(|_| Err(Error::Parse("the CEL parser panicked".into())));
        }
    }
    // No threads on this platform: parse here.
    parse_here(expr)
}

/// [`parse`], on the current thread.
fn parse_here(expr: &str) -> Result<cel::IdedExpr, Error> {
    let parsed = std::panic::catch_unwind(|| {
        cel::parser::Parser::new()
            .max_recursion_depth(PARSER_RECURSION_LIMIT)
            .parse(expr)
    })
    .map_err(|_| Error::Parse("the CEL parser panicked".into()))?;
    parsed.map_err(|e| {
        let message = e.to_string();
        // The parser reports its recursion limit as a syntax error.
        if message.contains("Recursion limit of") {
            Error::LimitExceeded(format!(
                "nesting exceeds the parser's recursion limit {PARSER_RECURSION_LIMIT}"
            ))
        } else {
            Error::Parse(message)
        }
    })
}

/// Converts a CEL expression to an SQL condition with every literal inline.
///
/// String literals are escaped by the dialect. Use [`convert_parameterized`]
/// to bind values to placeholders instead.
pub fn convert(expr: &str, options: &Options) -> Result<String, Error> {
    let ast = parse(expr)?;
    converter::Converter::new(options, false)?.run(&ast)
}

/// Converts a CEL expression to an SQL condition whose string, number and
/// bytes literals are bound to placeholders.
///
/// Literals the SQL text needs as literals stay inline: a regular
/// expression, the prefix or suffix of `startsWith()`/`endsWith()`, a format
/// string, a duration, a `split()` limit, and `true`, `false` and `null`.
pub fn convert_parameterized(expr: &str, options: &Options) -> Result<Converted, Error> {
    let ast = parse(expr)?;
    let mut converter = converter::Converter::new(options, true)?;
    let sql = converter.run(&ast)?;
    Ok(Converted {
        sql,
        params: converter.into_params(),
    })
}

/// The examples of README.md, run as doc tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_stack_fits_the_deepest_input_on_every_target() {
        // The deepest input the pre-scan lets through needs more than the
        // about 30 MB measured unoptimized, and no more than the stack asked
        // for first, which a 32-bit target can reserve too.
        let deepest = parser_stack_needed(MAX_SOURCE_NESTING, 0);
        assert!(deepest >= 30 << 20, "{deepest}");
        assert!(deepest <= PARSER_STACK_SIZE);
        const { assert!(PARSER_STACK_SIZE <= 64 << 20) };
        #[cfg(target_pointer_width = "32")]
        const {
            assert!(PARSER_STACK_SIZE == 32 << 20)
        };
        // Shallow input asks for little; a run of conditionals is capped.
        assert!(parser_stack_needed(4, 0) < 2 << 20);
        assert_eq!(parser_stack_needed(10, usize::MAX), PARSER_STACK_SIZE);
    }
}
