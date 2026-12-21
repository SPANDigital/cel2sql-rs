# CLAUDE.md

Guidance for working in this repository.

## What this is

`cel2sql` (crate) / `SPANDigital/cel2sql-rs` (repo): CEL expressions to SQL
`WHERE` conditions, the Rust library of the cel2sql family. Go
(`SPANDigital/cel2sql`) is the original; Python (`pycel2sql`), Java
(`cel2sql4j`) and .NET (`Cel2Sql.NET`) are the other ports. All are held to
the shared conformance suite (`SPANDigital/cel2sql-conformance`); its
`SPEC.md` is normative for the SQL text.

## Layout

- `src/lib.rs` — public API: `convert`, `convert_parameterized`, `Options`
  (builder), `Dialect` (enum), `Converted`, `Value`.
- `src/error.rs` — `Error`; `kind()` gives the suite's error kind names.
- `src/schema.rs` — `Schema`, `FieldSchema` (what a type checker would say).
- `src/ast.rs` — reading the `cel` crate's AST: calls, literals, operator
  precedence, and `Comp`, which recognises the comprehension each macro
  (`all`, `exists`, `exists_one`, `map`, `filter`) expands to.
- `src/converter/` — the converter, split by concern: `mod.rs` (dispatch,
  logical operators, comparisons, `in`, arithmetic, fields, indexes,
  literals), `types.rs` (type inference without a checker: boolean, bytes,
  NULL columns, list columns), `json.rs`, `strings.rs` (methods, functions,
  `has()`, casts, regex), `timestamps.rs`, `comprehensions.rs`.
- `src/dialect/mod.rs` — the `SqlDialect` trait; default methods mirror
  Python's `dialect/_base.py` hooks. One module per dialect
  (`postgres.rs`, `mysql.rs`, `sqlite.rs`, `duckdb.rs`, `bigquery.rs`,
  `spark.rs`, `opensearch.rs`).
- `src/util.rs` — identifier validation, double formatting, durations,
  RE2 conversion.
- `conformance/` — pinned copy of the suite (`VERSION`) plus this repo's
  `gaps.yaml`.
- `tests/conformance/` — the text runner (`harness = false`): `suite.rs`
  (loading, `build_options`, one unit, gaps rule), `rules.rs` (the runner's
  own rules on a tiny suite), `main.rs` (tally, capability probes).
- `tests/api.rs` — API behaviour the suite does not cover.

## How decisions are made without a type checker

The converter follows Go's structure (`cel2sql.go`: call dispatch,
comprehension shapes, "top"/"whole" tracking, precedence-based parentheses)
and Python's schema-based decisions (`_converter.py`):

- A bare identifier is looked up as a field of every schema; `table.field`
  in `schemas[table]`.
- JSON: a `json_variable` root, or a schema field with `is_json`. A JSON
  variable's declared value type (`int`, `list<string>`, ...) makes a value a
  number or a list.
- Lists: schema `repeated`. Booleans and bytes: the schema's `type_name`.
- Timestamps in arithmetic are recognised by function (`timestamp()`,
  `duration()`, `interval()`, `date()`, ...) and by a few column names, as
  in Python.

## Running

Native toolchain (Homebrew rustup, not on PATH by default):

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test                              # unit, API, doc and conformance tests
cargo test --test conformance           # just the conformance tally
CONFORMANCE_VERBOSE=1 cargo test --test conformance   # also list expected failures
```

There is also `../rs.sh 'cargo …'`, which runs cargo in a `rust:1` podman
container with this repo mounted at `/src`.

## Conformance workflow

- Sync: `scripts/sync-conformance.sh [ref]` (identical below its header to
  the Go and Python copies) replaces `conformance/cases`,
  `environments.yaml` and `fixtures`, and writes `VERSION`; `gaps.yaml` is
  never touched.
- The runner claims only the dialects in `Dialect::ALL`; others are skipped
  as "dialect not implemented", so `gaps.yaml` lists defects of implemented
  dialects only. Adding a dialect: add the variant and its `SqlDialect`
  module, then fix or record each failure.
- Gap rules: an unlisted failure fails; a listed unit that passes fails as a
  stale gap (unless its rows check applies and did not run); `gaps.yaml`
  entries must name real cases and dialects on which the case runs.
- Capabilities claimed: 8 of 9 (`type-check` is not; a probe checks that an
  ill-typed `name == 1` converts). Each claim has a probe in `main.rs`.
- Rows checks (executing SQL on real engines) are not implemented yet.
