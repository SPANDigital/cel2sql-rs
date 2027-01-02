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
- `src/converter/` — the converter, split by concern: `null_lists.rs` (the
  NULL test of a list, concatenations, lists of lists), `mod.rs` (dispatch,
  logical operators, comparisons, `in`, arithmetic, fields, indexes,
  literals), `types.rs` (type inference without a checker: boolean, bytes,
  NULL columns, list columns), `json.rs`, `key_chains.rs` (a string index
  of a JSON value made the field of its name before conversion),
  `names.rs` (iteration variables
  renamed where they differ only in case from a name they read),
  `strings.rs` (methods, functions,
  `has()`, casts, regex), `timestamps.rs`, `comprehensions.rs` (subqueries,
  or higher-order functions where `SqlDialect::comprehensions_as_lambdas`:
  Spark's `exists(L, x -> p)`, `forall`, `array_size(filter(...)) = 1`,
  `transform`, `filter`).
- `src/dialect/mod.rs` — the `SqlDialect` trait; default methods mirror
  Python's `dialect/_base.py` hooks. One module per dialect
  (`postgres.rs`, `mysql.rs`, `sqlite.rs`, `duckdb.rs`, `bigquery.rs`,
  `spark.rs`, `opensearch.rs`).
- `src/util.rs` — identifier validation, double formatting, durations,
  RE2 conversion and the regex guard.
- `src/reserved.rs` — each dialect's reserved words: SPEC.md's appendix
  "Reserved words", word for word, sorted for a binary search. They are the
  only lists: field names, column names (`validate_column_name`) and
  iteration variables are checked against the dialect's own. A JSON key
  (`validate_key_name`) is data inside a quoted path and meets no list and no
  length limit, only the plain-name check (`util::validate_json_key`; SPEC.md,
  "Reserved words", "JSON keys"), except on OpenSearch, which writes it bare
  and checks it as a field name. A JSON column `t.col` is written bare, so
  it is a column name (`write_json_base`, and the deep `has()` path in
  `visit_has`, call `validate_column_name`). `t.doc["k"]` and `t["doc"].k`
  on a JSON column are paths, as `t.doc.k` is (`member_index`,
  `member_dot`). A string index of a non-JSON value is written bare and
  checked as a field name. A unit test compares them with `conformance/SPEC.md`; after
  a sync that changes the appendix, regenerate them from it.
- `src/re2.rs` — whether a pattern compiles as RE2: a port of Go's
  `regexp/syntax` checks (as Python's `_re2.py` and Java's `Re2Syntax`),
  run last by every regex dialect (SPEC.md, "Regular expression safety",
  rule 9).
- `conformance/` — pinned copy of the suite (`VERSION`, and its `SPEC.md`)
  plus this repo's `gaps.yaml`.
- `tests/conformance/` — the text runner (`harness = false`): `suite.rs`
  (loading, `build_options`, one unit, gaps rule), `rules.rs` (the runner's
  own rules on a tiny suite), `main.rs` (tally, capability probes).
- `tests/api.rs` — API behaviour the suite does not cover.
- `rows/` — workspace member `cel2sql-rows` (`publish = false`): the rows
  checks. `tests/rows/main.rs` (`harness = false`) runs every rows unit on
  real engines through `tests/conformance/suite.rs` (included by `#[path]`),
  `tests/rows/engines.rs` opens each engine (rusqlite, duckdb, postgres,
  mysql, reqwest for OpenSearch; containers via testcontainers),
  `tests/extra.rs` executes behaviour the suite does not assert. Its heavy
  dependencies (bundled DuckDB) stay out of the library's dev-dependencies.
- `.cargo/config.toml` — builds rusqlite's bundled SQLite with the math
  functions (`MOD`), as SQLite's own builds are.

## How decisions are made without a type checker

The converter follows Go's structure (`cel2sql.go`: call dispatch,
comprehension shapes, "top"/"whole" tracking, precedence-based parentheses)
and Python's schema-based decisions (`_converter.py`):

- A bare identifier is looked up as a field of every schema; `table.field`
  in `schemas[table]`.
- JSON: a `json_variable` root, or a schema field with `is_json`. A JSON
  variable's declared value type (`int`, `list<string>`, ...) makes a value a
  number or a list. A JSON variable with no value type is `dyn`
  (`is_json_list_variable`): used as a list it is a JSON list with an empty
  path (`json_array_source`, `json_key_list` with 0 steps,
  `write_json_root_index`). An index into a JSON list with no element type
  (`is_untyped_json_list_index`) is a JSON number beside a number. JSON
  lists of declared numbers are typed native arrays
  (`json_number_list_type`, `write_typed_json_array`, the `number` argument
  of `write_json_array_in_concat`; `has_typed_json_arrays`). A
  comprehension's list is read with its own variable hidden
  (`with_var_hidden`); PostgreSQL aliases `AS v(v)` where `v` names an
  environment variable (`names_environment_variable`: `Options::variables`
  and JSON variables, or without declared names the expression's own free
  names, `expression_names`, never every schema field) or an enclosing
  iteration variable (`shadows_iteration_variable`), compared without
  regard to ASCII case. An iteration variable that differs only in case
  from a name read inside its comprehension (an outer iteration variable or
  an environment variable) is renamed before conversion to the first free
  `name_N` (`converter/names.rs`, `rename_case_collisions`: a first pass
  looks for two spellings of one name and nearly always finds none; the
  renaming stops below the comprehension nesting limit, so each node is read
  by at most that many comprehensions). A variable written with a column
  name (`Options::column_alias`) is that name: an iteration variable equal to
  it, exactly or ignoring case, is renamed, and a generated name equal to an
  aliased column ignoring case is taken. An iteration variable is checked where
  its comprehension binds it (`visit_comprehension_as`,
  `SqlDialect::validate_iteration_variable`), before any dialect-specific
  form and whether or not the body reads it or the SQL writes it (OpenSearch's
  `(1 = 1 OR 1 = 1)` included). It is an alias, so it meets
  `SqlDialect::max_alias_length` (PostgreSQL 63, MySQL 256, BigQuery 300,
  none elsewhere), not the column limit, and the field-name rules:
  a plain name, not one of the dialect's reserved words
  (`SqlDialect::reserved_words`, the list `validate_field_name` uses). A CEL
  name that breaks them is refused with `invalid-field-name`, never renamed
  first, and a longer generated name has its base truncated to leave room
  for the suffix (`generated_name`). A comprehension over an empty literal
  list is folded to its constant (`FALSE`, `TRUE`, `0` for `size()` of
  `map()`/`filter()`) only after the iteration variables of the chain down
  to the `[]` pass these checks (`check_folded_names`,
  `skip_empty_concat_checked` where an empty operand of a concatenation is
  left out; SPEC.md, "Empty lists", "Names come first"). `==`/`!=` of an
  untyped JSON list index tests the element for JSON null
  (`write_json_index_null_guarded`, `SqlDialect::write_json_index_null_test`).
  Beside an operand that may fail (`may_fail`: not a literal, a column or a
  `dyn` value) the JSON-null branch adds `AND e IS NOT NULL`
  (`write_present_test`). Over a list of scalars whose predicate compares
  the element with a `dyn` value, `exists()`/`all()`/`exists_one()` take
  the forms of a list of objects (`predicate_null_where_cel_fails`,
  `compares_with_dyn_value`, which stops at an inner comprehension). Two
  values that can be null, a `dyn` value
  (`is_dyn_value`) beside another or a column, take `CASE WHEN Na OR Nb
  THEN [NOT (]Na AND Nb[)] ELSE a op b END` wherever they are
  (`two_values_can_be_null`, `write_two_values_comparison`); there Spark's
  null test is `schema_of_variant(...) = 'VOID'`
  (`Converter::two_values_null_test`).
  An untyped repeated JSON column in a concatenation is refused like `dyn`.
  SQLite and Spark read a path of several keys as one path argument
  (`json_extract(x, '$.a.b')`, `json_type(x, '$.a.b')`,
  `get_json_object(x, '$.a.b')`), never nested: a nested call reads the
  text of a JSON string as JSON. BigQuery indexes lists with `SAFE_OFFSET`.
  OpenSearch refuses `==`/`!=` of two columns
  (`SqlDialect::supports_two_column_equality`). A column or element whose
  NULL is CEL's null (`is_null_column`) compared with a literal or another
  such value (`null_safe_operands`) is null-safe by `!=` everywhere and by
  `==` below the top; `==` of two such values is null-safe at the top too
  (SPEC.md, "NULL columns"), a column beside a literal keeps `=` there.
- `+` (`may_give_string`): concatenation where an operand may give a
  string, a column declared with a text type (`schema::is_text_type`, the
  suite's text family) and a JSON value declared
  `string` included; its operands go in `concat_operands`, and on MySQL an
  index there, or into a list of strings (`is_string_element`), is read as
  text (`write_string_list_index[_const]`).
- Column names: a field or column name (after column aliases) meets
  `SqlDialect::max_column_name_length` (SPEC.md, "Limits", "Column names"):
  PostgreSQL 63, MySQL 64, BigQuery 300, OpenSearch 50,000, none on SQLite,
  DuckDB and Spark; past it, `invalid-field-name`.
- Key chains (SPEC.md, "JSON key chains"): before conversion, after the
  renaming of iteration variables, `fold_key_chains` makes every index by a
  string literal whose chain (through fields, string indexes and list
  indexes by an int literal) starts at a JSON variable not bound by a
  comprehension, at a table whose first key is a JSON column, or at an
  iteration variable over a list held in JSON (`range_is_json`, read in the
  scope around the comprehension), the field of its name. So
  `tree["a"]["b"]`, `tree.a["b"]`, `product.metadata["specs"].color` and
  `i["sku"].code` under `exists()` are converted by the field chain's code,
  in every context; there is no second path builder. Each chain is
  classified once from its top (linear). A chain on a non-JSON value
  (`t.rows[0]["a"]` over a repeated record column, a loop over a literal
  list or a list of strings, even named like a JSON variable), or one whose
  first step after the root is a list index, keeps its form. A key of a
  `dyn` JSON variable or of a JSON loop element, at any depth, is a `dyn`
  value like a key of a JSON column: the JSON-null test, the numeric cast,
  and a JSON list under `size()`/`in`.
- A list index between keys (`tree.rows[0].a.b`), or at the end of a
  chain that reaches a key (`tree.grid[0][1]`, `doc.labels[0]`), is a step
  of the JSON path. `path::Step` is typed: `Key(String)`, `Index(u32)`
  (a literal index, `[1u]` and `[1.0]` included, in 0..2^31),
  `Computed(&IdedExpr)` (an int expression or a JSON value read as an
  index) and `Nothing` (a literal CEL fails on: negative, a fraction,
  2^31 or more). A step's kind comes from the AST
  (`Converter::index_step`, memoized in `index_memo`), never from the text
  of a key; a key is a plain name. Path strings are built by
  `path::write_path`/`write_quoted_path` (`$.rows[0].a.b`; around a
  computed index `'$.rows[' || (K) || '].a'` on SQLite/DuckDB, `CONCAT(...)`
  on MySQL, `concat(...)` on Spark); BigQuery splits the path at a computed
  index (`JSON_QUERY_ARRAY(x, '$.rows')[SAFE_OFFSET(K)]`, then the rest as
  one path, `split_at_computed`). `K` is written by
  `Converter::write_computed_index` with the dialect's
  `write_json_number_test`/`write_json_index_number` or
  `write_int_list_index` (SPEC.md, "Computed list indexes", "An index into
  a JSON list"). A read through a `Nothing` step is written `NULL`, with
  the forms around it kept. PostgreSQL and DuckDB write `->0`/`->(K)`
  (`write_arrow_step`); PostgreSQL's `has()` of such a path is the `->`
  chain. PostgreSQL `jsonb` (`root_jsonb`) guards a trailing index and an
  index followed by another index (`guarded_lists`, `write_guarded_read`:
  `CASE WHEN jsonb_typeof(x->'grid') = 'array' THEN ... END`), and MySQL
  every indexed list, the last too (`indexed_lists`, `guard_indexed_read`;
  the root itself as `JSON_TYPE(x)`), as both read an index of a value
  that is not a list (SPEC.md, "An index reads only a list"). Spark's
  `has()` after an index parses only the element (`get_json_object` up to
  the index) under `CASE WHEN get_json_object(<parent path>) IS NOT NULL`;
  `has(x[i].f)` and `has()` of a key of a loop element fail there with
  `unsupported-dialect-feature`; SQLite tests a loop element
  `r.type = 'object'` first (`write_json_element_object_test`). OpenSearch
  refuses every index step with `unsupported-dialect-feature`.
- `x in <dyn JSON value>` (a `dyn` variable, a key chain of one or of a
  JSON column, a loop element, an element of an untyped JSON list) is a
  `CASE` on its JSON type, element membership for an array and key
  membership for an object, NULL otherwise (`visit_in_dyn_json`,
  `SqlDialect::write_dyn_membership`; Spark's `from_json` `ARRAY`/`MAP`
  form); a `map` variable held in JSON takes the object branch only. The
  key sought is a value, never a path step. A list whose type is declared
  keeps the JSON list forms. What is sought (`dialect::Sought`) picks the
  forms (SPEC.md, "A value sought that is not a string literal"): a string
  literal or JSON value (`Text`) the text forms; a column (`Column`,
  `is_null_column`) and a number literal (`Number`) the type-exact list
  branch `write_typed_json_array_membership` (PostgreSQL
  `X @> jsonb_build_array(v)`, MySQL `JSON_OVERLAPS(JSON_ARRAY(v), X)`,
  SQLite `"$type" IN (...)`, DuckDB/BigQuery a `CASE` on each element's
  type; Spark refuses), a number's object branch `FALSE`, a column's
  below the top `CASE WHEN v IS NULL THEN FALSE ELSE ... END` where the
  key test is NULL for a NULL key (`key_membership_is_null_for_null_key`);
  anything else (`MayFail`) adds `AND v IS NOT NULL` to the map guard
  below the top where the key test is FALSE for NULL (PostgreSQL, SQLite,
  BigQuery). A value sought that itself holds a membership or a loop
  (`holds_membership_or_loop`) is treated as `Text`, so the guard's second
  copy never nests (linear).
- Columns of a loop source are private (SPEC.md, "Columns of a loop
  source"): PostgreSQL `AS r(r)`; MySQL
  ``JSON_TABLE(... COLUMNS(`$value` ...))`` read as ``r.`$value` `` (a
  derived table of `map()`/`filter()` keeps `value`,
  `Converter::is_derived_table_var`); SQLite
  `(SELECT value AS "$value", type AS "$type" FROM json_each(X)) AS r`
  and membership `EXISTS (SELECT 1 FROM (SELECT value AS "$value" FROM
  json_each(X)) WHERE "$value" = v)` (`key AS "$key"` for keys), and
  `(SELECT X AS "$json"), json_each("$json")` only when `X` reads an
  unqualified column named like a `json_each` column
  (`reads_bare_json_each_column`, from the AST); DuckDB membership in the
  same subquery form. `$` cannot appear in a CEL identifier or a column
  alias (`validate_column_name`), so no user name can be one of these.
- Loop elements of an untyped JSON list compared with a value
  (`write_dyn_element_comparison`, `dyn_element_vars`; SPEC.md, "Loop
  elements compared with a value") are guarded by JSON type: `CASE WHEN
  <kind test> THEN <cmp> ELSE FALSE END` for `==` (`ELSE TRUE` for `!=`,
  no `ELSE` for an ordering), `r == null` the JSON-null test, through the
  dialect's `write_json_element_kind_test`/`_kind_value`/`_null_test`.
  An element is read as JSON (`element_read_as_json`) when compared with
  a number, bool or null, ordered, indexed, sought in or not read. Spark
  and OpenSearch refuse.
- Computed indexes also take `double(i)` (`write_double_list_index`, whole
  and in range), `dyn(i)` (as `i`) and an element of an untyped JSON list
  read through its own index (the JSON number there, tested and made an
  int). A literal index that is negative or 2^31 or more into a native list
  is a `NULL` read (OpenSearch refuses); `has()` through a `Nothing` step
  keeps its guard around the NULL read below the top
  (`write_json_nothing_object_test`).
- `has()` of a JSON key goes through `write_json_has`: at the top the plain
  form; away from it (under `NOT`, in a comparison, a list, ...) `CASE WHEN
  <parent is an object> THEN <form> END`, parenthesized under `NOT`
  (SPEC.md, "`has()` where CEL fails"; `SqlDialect::write_json_has_guard`).
  The parent is read as the JSON null test reads a value
  (`SqlDialect::write_json_object_test`; the column or variable itself for
  one key). PostgreSQL's one-key form is `x->'k' IS NOT NULL` on `jsonb`
  too: `x ? 'k'` is true of a list holding `"k"` or of the string `"k"`. Spark's `from_json`/`map_contains_key` form
  is NULL where CEL fails already and takes no guard
  (`json_has_needs_object_guard`), nor does OpenSearch, which refuses
  `has()` of a key.
- Limits: depth 100 and 50,000 bytes of SQL by default (`check_limits` on
  every visit and once at the end); in the parameterized conversion bound
  string and bytes values count toward the length (`param_text_length`).
- Lists: schema `repeated`. Booleans and bytes: the schema's `type_name`.
- Timestamps on SQLite: a comparison of two timestamps writes each operand
  with `write_julian_day_operand`, which steps through moves and identity
  casts `timestamp(ts)` top down, counting each step toward the depth limit,
  to `julianday(x, m1, m2, ...)`; outside a comparison a moved timestamp is
  `strftime('%Y-%m-%d %H:%M:%f', x, m)`, one call per move. `timestamp(ts)`
  of a timestamp is `ts` on every dialect. A duration finer than
  `SqlDialect::duration_resolution_ns` (a microsecond; a millisecond on
  SQLite) is refused.
- Timestamps in arithmetic are recognised by function (`timestamp()`,
  `duration()`, `interval()`, `date()`, ...) and by a few column names, as
  in Python.
- `timestamp(n)` of an int (`is_int_expression`: an int or uint literal,
  `int(x)`, a column declared with an integer type, a JSON int, a negation
  or arithmetic of those) is seconds after the epoch (MySQL: `TIMESTAMP
  '1970-01-01 00:00:00' + INTERVAL n SECOND`), through
  `SqlDialect::write_timestamp_from_unix_seconds` (`unix_seconds` of
  `write_timestamp_comparison_operand` on SQLite).
- A duration outside timestamp arithmetic (a comparison with a `duration()`
  operand, or timestamp − timestamp via `write_timestamp_difference`) is
  refused where `SqlDialect::supports_duration_values` is false (MySQL,
  SQLite, OpenSearch), and so is a duration in `in`. A timestamp ±
  `interval()`, or ± a conditional of durations (parenthesized; refused
  where `supports_conditional_durations` is false, MySQL), goes through
  `write_timestamp_interval_arithmetic` (BigQuery: the operators). A sum or
  difference of durations moves the timestamp by each in turn
  (`duration_moves`, one pass; each sum still counts toward the depth
  limit): `x - (d1 + d2)` is `x - d1 - d2`, nested calls on BigQuery and
  OpenSearch, one `julianday()` modifier per duration on SQLite.
- Integer `/` and `%` (`write_int_division`): one int operand
  (`is_int_expression`, memoized by node so it stays linear; a double
  literal keeps `/`), or any `%`, takes the dialect's truncating form
  (`int_division_operator`: `DIV`, `//`, `div`, BigQuery's `DIV(a, b)`;
  `modulo_operator`: `%` on OpenSearch and SQLite, else `MOD()`). A literal 0 divisor
  is `invalid-arguments`; any other non-literal divisor is `NULLIF(d, 0)`.
  While an operand is written (`json_int_cast`, `int_division_operand`,
  through arithmetic only) a JSON int or uint is cast to the dialect's type
  (`write_json_int`), as in the argument of `timestamp(n)`, and on
  PostgreSQL, whose EXTRACT is a numeric (`accessor_is_integer`), an
  accessor is cast to BIGINT. A JSON uint is cast to
  `SqlDialect::json_uint_type` wherever it is (`build_json_path`; refused
  where `None`: SQLite, OpenSearch), and `/` with one takes
  `json_uint_division_operator` (`DIV(a, b)` on PostgreSQL, refused on
  Spark).
- Duration accessors (`write_duration_accessor`, for an `is_duration_value`
  receiver) are totals through `SqlDialect::write_duration_total`, refused
  where `supports_duration_values` is false.
- Lists that may be NULL: Spark's list length is always `array_size()`
  (`size()` is -1 for NULL without ANSI mode), and `exists_one()` takes no
  list guard there; elsewhere `size()` of `map()`/`filter()` over a list
  that may be NULL is `CASE WHEN T(L) THEN <length> END`. `T(l)`, the
  NULL test of a list (`converter/null_lists.rs`, `has_list_null_test`
  memoized by node; SPEC.md, "NULL lists in a concatenation"): none for a
  literal, `l IS NOT NULL` for a list column (not on BigQuery), a repeated
  JSON column, a JSON key list or a split, `T(r)` for map()/filter() of
  `r`, `T(a) AND T(b)` for `a + b`, per branch for a conditional. It guards
  a concatenation on PostgreSQL (`guards_list_concatenation`, once around a
  chain: `covered_concats`) and a map()/filter() operand of `+` on MySQL
  and DuckDB (`guards_built_list_concat_operand`). An empty literal operand
  of `+` is dropped (`skip_empty_concat`). A repeated JSON column takes
  the guards of a list column (`write_null_list_guard`, `has_null_list_guard`,
  membership via `json_column_membership_is_null_safe`); so does
  `map()`/`filter()` of a list with a `T` as the list of `all()`/`exists()`/
  `exists_one()` (`is_built_list_over_null_list`, guard `T(r)`). A column of lists
  (`is_list_of_lists_column`) is measured by `write_list_of_lists_length`;
  BigQuery refuses lists of lists (`supports_lists_of_lists`).
  `size(a + b)` takes no `COALESCE`; `size([])` is `0`.
- Spark element comparisons: an element (any lambda's iteration variable,
  `lambda_element_other`) compared by `!=` anywhere, or by `==` in null-safe
  scope (`in_null_safe_scope`: an `exists()` away from the top, any
  `forall()`, and every lambda inside one), is `<=>`, wrapped in `CASE WHEN
  F(e) THEN ... END` where the other operand has a failure test
  (`has_failure_test`, `write_failure_test`; SPEC.md, "The other
  operand"); a field of a row element is tested on the row, `r IS NOT
  NULL` (`row_element_of_field`). A `filter()` (and the filter of a
  three-argument `map()`, `write_spark_filter`) whose predicate can be NULL
  where CEL fails (`predicate_can_be_null`, by form: anything but boolean
  literals, `==`/`!=` of literals, columns and elements, and `!`/`&&`/`||`
  of those), wrote a failure test or a JSON-null form that is NULL where a
  value is missing (the two-values form, `AND e IS NOT NULL`; all counted in
  `failure_tests`) or reads a JSON object field is one pass
  of `aggregate(L, CAST(array() AS ARRAY<T>), (__result__, x) -> CASE p
  WHEN TRUE ... END)`: `filter(L, x -> p)` is written once and its `L` and
  `p` moved into the `aggregate()` (`spark_element_type` gives `T`), so the
  text and the time stay linear in the nesting. Where `T` is unknown
  (`spark_element_type_is_unknown`: a `dyn` list, an untyped repeated JSON
  column) the start is `slice(L, 1, 0)`. The accumulator is the first free
  name, compared without regard to ASCII case (`accumulator_name`): a
  memoized scan (`has_accumulator_like_name`, an aliased column counted
  only where its identifier is used) finds no `__result*__` name in nearly
  every case, and only then are the names of `L` and `p` read, from a list
  memoized per node (`accumulator_like_names`). `exists_one()` counts with
  `filter()`, so the same rule decides its `CASE WHEN forall(L, x -> (p) IS
  NOT NULL) THEN ... END` guard.
  List indexes are `get(L, i)`; zone accessors `from_utc_timestamp`.

## Running

Native toolchain (Homebrew rustup, not on PATH by default):

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test                              # unit, API, doc and conformance tests (root package only)
cargo test --test conformance           # just the conformance tally
CONFORMANCE_VERBOSE=1 cargo test --test conformance   # also list expected failures
cargo package -p cel2sql --list         # the published files: src/, README, CHANGELOG, licences
```

Rows checks (`rows/tests/rows/main.rs` documents every variable):

```sh
CEL2SQL_RS_ROWS_ENGINES=sqlite,duckdb cargo test -p cel2sql-rows   # no containers
export DOCKER_HOST=unix://$(podman machine inspect --format '{{.ConnectionInfo.PodmanSocket.Path}}') TESTCONTAINERS_RYUK_DISABLED=true
cargo test -p cel2sql-rows                                          # + postgres:16, mysql:8.4
CEL2SQL_RS_POSTGRES_IMAGE=postgres:17 CEL2SQL_RS_MYSQL_IMAGE=mysql:8.0 cargo test -p cel2sql-rows
CEL2SQL_CONFORMANCE_POSTGRESQL_VERSION=17 cargo test -p cel2sql-rows   # the suite's convention, when no *_IMAGE is set
CEL2SQL_RS_TEST_OPENSEARCH=1 CEL2SQL_RS_ROWS_ENGINES=opensearch cargo test -p cel2sql-rows
CEL2SQL_RS_DUCKDB_SCRIPT=/path/x.sql ...   # inline DuckDB queries for `duckdb -csv -noheader < x.sql`
```

Set `DOCKER_HOST` before any run that starts containers. Each engine's
container is removed before the next starts.

There is also `../rs.sh 'cargo …'`, which runs cargo in a `rust:1` podman
container with this repo mounted at `/src`.

## Conformance workflow

- Sync: `scripts/sync-conformance.sh [ref]` (identical below its header to
  the other libraries' copies; `SPEC.md` is copied for `src/reserved.rs`'s
  test) replaces `conformance/cases`, `environments.yaml`, `fixtures` and
  `SPEC.md`, and writes `VERSION`; `gaps.yaml` is never touched.
- The runner claims only the dialects in `Dialect::ALL`; others are skipped
  as "dialect not implemented", so `gaps.yaml` lists defects of implemented
  dialects only. Adding a dialect: add the variant and its `SqlDialect`
  module, then fix or record each failure.
- Gap rules: an unlisted failure fails; a listed unit that passes fails as a
  stale gap (unless its rows check applies and did not run); `gaps.yaml`
  entries must name real cases and dialects on which the case runs.
- The runner passes an environment's `column_aliases` to
  `Options::column_alias`, one call per entry; the variables keep their CEL
  names for `variables` and `json_variable`.
- Capabilities claimed: 8 of 9 (`type-check` is not; a probe checks that an
  ill-typed `name == 1` converts). Each claim has a probe in `main.rs`.
- Rows checks run each rows unit's inline and parameterized SQL on the
  suite's fixtures, in one session per engine, and apply the same gap rules
  (a listed unit whose rows now pass is a stale gap). PostgreSQL binds
  numbers, booleans and bytes with their own types and strings as `unknown`
  text; MySQL uses server-side prepared statements; OpenSearch must plan
  each query on the SQL plugin's current engine (`_explain` has `root`).
- Engine versions verified: PostgreSQL 16 and 17, MySQL 8.0 and 8.4, SQLite
  (bundled), DuckDB (the crate's bundled version, and inline SQL on the
  1.4.5, 1.5.6 and 2.0.0 CLIs), OpenSearch 3.5.0.

## Release

`.github/workflows/release.yml`: a `v*` tag runs CI (`workflow_call`), checks
the tag against `Cargo.toml`'s version, publishes with `CARGO_REGISTRY_TOKEN`
and creates the GitHub release from CHANGELOG.md's `## [X.Y.Z]` section
(rename `[Unreleased]` before tagging).
