# cel2sql

Convert [CEL](https://cel.dev) (Common Expression Language) expressions to SQL
`WHERE` conditions, in Rust.

```text
name == "Alice" && age >= 18 && tags.exists(t, t.startsWith("admin"))
```

becomes, on PostgreSQL,

```sql
name = 'Alice' AND age >= 18 AND EXISTS (SELECT 1 FROM UNNEST(tags) AS t WHERE t LIKE 'admin%' ESCAPE E'\\')
```

This is the Rust library of the cel2sql family; see
[The cel2sql family](#the-cel2sql-family).

## Status

**In development.** PostgreSQL is implemented and passes every PostgreSQL case
of the shared conformance suite (v0.16.0) in text, parameters and errors.
MySQL, SQLite, DuckDB, BigQuery, Spark and OpenSearch are to follow, and the
crate is not yet published on crates.io.

## Quick start

```toml
[dependencies]
cel2sql = { git = "https://github.com/SPANDigital/cel2sql-rs" }
```

```rust
use cel2sql::{convert, convert_parameterized, FieldSchema, Options, Schema};

// Inline SQL.
let sql = convert(r#"name == "Alice" && age >= 18"#, &Options::new())?;
assert_eq!(sql, "name = 'Alice' AND age >= 18");

// Parameterized SQL: literals are bound to $1, $2, ...
let converted = convert_parameterized(r#"name == "Alice" && age >= 18"#, &Options::new())?;
assert_eq!(converted.sql, "name = $1 AND age >= $2");

// What a column is comes from a schema: JSON, arrays, booleans, bytes.
let options = Options::new().schema(
    "product",
    Schema::new(vec![
        FieldSchema::new("metadata", "jsonb").json(true),
        FieldSchema::new("tags", "text").repeated(),
    ]),
);
let sql = convert(r#"product.metadata.brand == "Acme""#, &options)?;
assert_eq!(sql, "product.metadata->>'brand' = 'Acme'");
# Ok::<(), cel2sql::Error>(())
```

cel2sql parses CEL with the [`cel`](https://crates.io/crates/cel) crate and
does not type-check it. Where the SQL depends on what a column is, say so
with `Options::schema` (JSON and `jsonb` columns, native arrays, boolean and
bytes columns) and `Options::json_variable` (a variable held in one JSON
column). Errors are `cel2sql::Error`, whose `kind()` names the conformance
suite's error kinds (`unsupported-dialect-feature`, `invalid-arguments`,
`limit-exceeded`, ...).

## Conformance

The library is held to the shared conformance suite,
[SPANDigital/cel2sql-conformance](https://github.com/SPANDigital/cel2sql-conformance).
A pinned copy lives in `conformance/` (`conformance/VERSION`), with the cases
this library is known to fail in `conformance/gaps.yaml`. `cargo test --test
conformance` runs every case on every implemented dialect and prints a tally.

## The cel2sql family

*(The shared family block will be added here.)*

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Copyright SPAN Digital.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this crate by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
