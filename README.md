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

cel2sql-rs is a Rust port of [cel2sql](https://github.com/SPANDigital/cel2sql),
the original Go library; see [The cel2sql family](#the-cel2sql-family).

## Status

**Released on crates.io as [`cel2sql`](https://crates.io/crates/cel2sql)**
(`cargo add cel2sql`). All seven dialects pass every case of the shared
conformance suite (v0.25.0) in SQL text, parameters and error kinds, and the
generated SQL selects the expected rows on PostgreSQL, MySQL, SQLite, DuckDB
and OpenSearch.

## Dialects

| Dialect | `Dialect` | Placeholders | Notes |
|---|---|---|---|
| PostgreSQL 16+ | `PostgreSql` (default) | `$1` | native arrays, `json`/`jsonb` |
| MySQL 8.0.17+ | `MySql` | `?` | lists are JSON arrays; no `split()` or `join()` |
| SQLite 3.38+ | `Sqlite` | `?` | lists are JSON text; no regex, `split()` or `join()` |
| DuckDB 1.4–2.0 | `DuckDb` | `$1` | native lists |
| BigQuery | `BigQuery` | `@p1` | native arrays, `JSON_VALUE`/`JSON_QUERY` |
| Apache Spark SQL | `Spark` | `?` | native arrays, `get_json_object`; comprehensions are higher-order functions (`exists`, `forall`, `filter`, `transform`); `split()` takes a literal delimiter |
| OpenSearch SQL (3.x) | `OpenSearch` | `?` | `NOT` pushed down to the leaves; `exists()` on multi-valued and `nested` fields |

A feature a dialect has no faithful form for fails with
`Error::UnsupportedDialectFeature` rather than giving SQL that selects other
rows. For OpenSearch, `cel2sql::opensearch_mapping` builds a `Schema` from an
index mapping (`GET /<index>/_mapping`); it needs the default
`opensearch-mapping` feature.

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
this library is known to fail in `conformance/gaps.yaml` (none at present).
`cargo test --test conformance` runs every case on every dialect and prints a
tally; the rows checks run the generated SQL on real engines (see
[Development](#development)).

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test                         # unit, API, doc and conformance text tests
cargo test --test conformance      # just the conformance tally (text, parameters, errors)
```

The rows checks are the `rows/` package of the workspace (not published).
They load the suite's fixtures into each engine and run every case's SQL,
inline and with bound parameters:

```sh
# SQLite and DuckDB only (in memory, bundled; no containers)
CEL2SQL_RS_ROWS_ENGINES=sqlite,duckdb cargo test -p cel2sql-rows

# also PostgreSQL 16 and MySQL 8.4 in containers (Docker, or Podman with DOCKER_HOST set)
cargo test -p cel2sql-rows

# other versions, a running server, and OpenSearch 3.5.0 (opt-in)
CEL2SQL_RS_POSTGRES_IMAGE=postgres:17 CEL2SQL_RS_MYSQL_IMAGE=mysql:8.0 cargo test -p cel2sql-rows
CEL2SQL_RS_POSTGRES_URL='host=localhost user=postgres password=postgres' CEL2SQL_RS_ROWS_ENGINES=postgresql cargo test -p cel2sql-rows
CEL2SQL_RS_TEST_OPENSEARCH=1 cargo test -p cel2sql-rows    # or CEL2SQL_RS_OPENSEARCH_URL=http://localhost:9200
```

`CONFORMANCE_VERBOSE=1` lists expected failures; `rows/tests/rows/main.rs`
documents every variable. The suite is updated with
`scripts/sync-conformance.sh <ref>`.

## The cel2sql family

cel2sql is implemented in five languages. Every implementation converts CEL to SQL for the same seven dialects — PostgreSQL, MySQL, SQLite, DuckDB, BigQuery, Spark and OpenSearch — and is held to the same [conformance suite](https://github.com/SPANDigital/cel2sql-conformance): each case is a CEL expression, the SQL it must become on each dialect, and the rows that SQL must select on a real database.

| Language | Repository | Package | Install |
|---|---|---|---|
| Go (the original) | [cel2sql](https://github.com/SPANDigital/cel2sql) | [`github.com/spandigital/cel2sql/v4`](https://pkg.go.dev/github.com/spandigital/cel2sql/v4) | `go get github.com/spandigital/cel2sql/v4` |
| Python | [pycel2sql](https://github.com/SPANDigital/pycel2sql) | [`pycel2sql`](https://pypi.org/project/pycel2sql/) | `pip install pycel2sql` |
| Java | [cel2sql4j](https://github.com/SPANDigital/cel2sql4j) | [`com.spandigital:cel2sql4j`](https://central.sonatype.com/artifact/com.spandigital/cel2sql4j) | Gradle or Maven, see the cel2sql4j README |
| .NET | [Cel2Sql.NET](https://github.com/SPANDigital/Cel2Sql.NET) | `Cel2Sql` (not yet on NuGet) | build from source |
| Rust — this library | [cel2sql-rs](https://github.com/SPANDigital/cel2sql-rs) | [`cel2sql`](https://crates.io/crates/cel2sql) | `cargo add cel2sql` |

This library pins suite [v0.25.0](https://github.com/SPANDigital/cel2sql-conformance/releases/tag/v0.25.0) in `conformance/VERSION` and passes every case. See how every implementation does on each case on the [parity page](https://spandigital.github.io/cel2sql-conformance/parity.html), and this library's known gaps in [`conformance/gaps.yaml`](conformance/gaps.yaml).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Copyright SPAN Digital.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this crate by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
