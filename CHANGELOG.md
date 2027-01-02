# Changelog

All notable changes to this crate are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate
follows [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.20.0] - 2027-01-02

Conformance suite v0.35.1.

### Security

- The columns of a loop source have private names, so a loop column can no
  longer capture an outer column of the same name: SQLite's `json_each`
  columns are read through `(SELECT value AS "$value", type AS "$type"
  FROM json_each(X))`, MySQL's `JSON_TABLE` column is `` `$value` ``, and
  PostgreSQL names the column `AS r(r)`. `tree.rows.exists(r, key in r)` on
  SQLite read `json_each`'s `key`, not the outer column. Where the argument
  of `json_each` reads an unqualified column named like one of its columns,
  SQLite writes `(SELECT X AS "$json"), json_each("$json")`; this is decided
  from the AST, and `$` cannot appear in a CEL name or column alias.

### Changed

- A NULL column sought in a JSON list holding a JSON null is found
  (`null in [null]`): MySQL's v0.34 `COALESCE(v MEMBER OF(X), ...)` list
  form is reverted to `JSON_OVERLAPS(JSON_ARRAY(v), X)`. A column or a number
  sought in a `dyn` list is compared type-exactly (PostgreSQL
  `X @> jsonb_build_array(v)`, SQLite `"$type" IN (...)`, DuckDB and
  BigQuery a `CASE` on each element's JSON type); a NULL column sought in an
  object is FALSE (below the top `CASE WHEN v IS NULL THEN FALSE ...`), and
  a number sought in an object is FALSE. A value sought that may fail stays
  NULL in a map: PostgreSQL, SQLite and BigQuery add `v IS NOT NULL` to the
  guard. Spark refuses a column or a number sought in a `dyn` value.
- A loop element of an untyped JSON list compared with a value is guarded
  by its JSON type: `r == 1` is false, not a cast error, where the element
  is a string or an object. Spark refuses these comparisons.
- Computed indexes: `double(i)` and `dyn(i)` indexes, and an index read
  through another computed index (`tree.grid[0][tree.ix[tree.n]]`), convert;
  a list under `size()`, `in` and loops at a computed index is read as JSON
  on MySQL; `has()` through an index that reads nothing keeps its guard.
- A negative or overflowing literal index into a native list column is a
  NULL read, not an `invalid-arguments` error (OpenSearch refuses).
- Review fixes: a value sought that may fail is NULL in a `dyn` list below
  the top too (`CASE WHEN v IS NOT NULL THEN ... END`); a column declared
  with a number type is sought as a number (JSON numbers, and a JSON null
  where it is NULL; never a string, never an object key); an index of a
  loop element compared with a number is guarded by the JSON type there;
  MySQL names a `map()`/`filter()` derived table's column `` `$value` ``
  where the body reads a column named `value`; an inner loop variable of
  the same name no longer changes how the outer element is read, and the
  outer element's form is restored after the inner loop; PostgreSQL types
  a bound number in `jsonb_build_array($1::numeric)`.
- DuckDB tests a value sought that may fail in the guard of a map
  (`AND v IS NOT NULL`): `list_contains` of a NULL is false in an empty list
  on DuckDB 2.0.1 (suite v0.35.1).

## [0.19.0] - 2027-01-01

### Security

- Every step of a chain counts toward the depth limit, a uint, double,
  computed or reads-nothing index included, and a computed index counts its
  own levels from where its step is: `has(tree.a.b[1u].c)` passed
  `max_depth(3)`, and an index of 110 keys converted under the default
  limit of 100.
- The operands of `in` are checked against the depth limit too: a deep
  chain inside a computed index of the list sought in
  (`"x" in tree.rows[tree.n.a.a...].b.b...`) converted past the limit.
- Nested membership converts in linear time: the test for a sought value
  that `json_each` would capture rendered that value twice at each level,
  so `(p ? "q" : "n") in page` nested 24 deep took minutes. The test now
  reads the expression tree once.

### Changed

- The element of a comprehension over a JSON list, kept as JSON for a
  membership test, is compared as a scalar by its text:
  `tree.rows.exists(r, r == "x" || "q" in r)` wrote `r = 'x'` against a
  jsonb element on PostgreSQL, which fails. PostgreSQL writes
  `(r #>> '{}')`, DuckDB `json_extract_string(r, '$')`, MySQL
  `JSON_UNQUOTE(r.value)` and BigQuery `JSON_VALUE(r)`.
- SQLite's `json_each` row id names (`rowid`, `_rowid_`, `oid`) count as
  columns it would capture.
- A NULL column sought in a JSON value is not found: `in` is FALSE, not
  NULL, in a JSON object's keys on MySQL, DuckDB and Spark, below the top.
  On MySQL, a column sought in a JSON list is
  `COALESCE(v MEMBER OF(X), CASE WHEN X IS NOT NULL THEN FALSE END)`,
  because `JSON_OVERLAPS(JSON_ARRAY(NULL), X)` is TRUE for a list holding
  a JSON null. On Spark, the map branch is
  `COALESCE(map_contains_key(M, v), CASE WHEN M IS NOT NULL THEN FALSE END)`.
  A missing JSON value sought stays NULL, and a literal keeps the form the
  suite pins.

- The conformance suite is v0.34.0 (850 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 411 failing
  units in 95 cases, all fixed below.
- `x in <dyn JSON value>` (a `dyn` variable, a key of one or of a JSON
  column, a loop element, an element of an untyped JSON list) is a `CASE`
  on its JSON type, everywhere, the top included: element membership for an
  array, key membership for an object, NULL for anything else, where CEL
  fails. `"q" in tree.a` is `CASE jsonb_typeof(tree->'a') WHEN 'array' THEN
  'q' = ANY(ARRAY(SELECT jsonb_array_elements_text(tree->'a'))) WHEN
  'object' THEN tree->'a'->'q' IS NOT NULL END` on PostgreSQL; MySQL tests
  keys with `MEMBER OF(JSON_KEYS(X))`, SQLite with `json_each`'s `key`,
  DuckDB with `json_keys`, BigQuery with `X['q'] IS NOT NULL`, Spark with
  `map_contains_key(from_json(..., 'MAP<STRING, STRING>'))`. A `map`
  variable held in JSON takes the object branch only. It was element
  membership alone, false for a key of an object. OpenSearch still refuses.
- A read at a list index that is the last step, or that another index
  follows, is made only where the list is an array, on PostgreSQL (`jsonb`)
  and MySQL, which read an index of a scalar or an object's key `"0"`:
  `doc.labels[0] == "x"` is `CASE WHEN jsonb_typeof(doc->'labels') =
  'array' THEN doc->'labels'->>0 END = 'x'` (was `doc->'labels'->>0 =
  'x'`). MySQL tests every list it indexes; the null test, `has()`,
  `size()` and `in` take the same read. Consecutive indexes are one path
  (`$.grid[0][1]`).
- A computed index into a list held in JSON is a step of the path:
  `tree.rows[tree.n].a` reads the index as a JSON number checked to be
  whole and in 0..2^31 - 1, then cast (`tree->'rows'->(CASE WHEN
  jsonb_typeof(tree->'n') = 'number' THEN ... END)->>'a'`); an int index is
  bounded the same way. An element of an untyped JSON list as an index
  fails with `unsupported-dialect-feature`.
- A literal list index that CEL fails on (negative, a fraction, 2^31 or
  more) reads nothing: the read is written `NULL`, the forms around it
  kept (`tree.rows[-1].a == "s"` is `NULL = 's'`). It was refused with
  `invalid-arguments`, or written into the path. `[1u]` and `[1.0]` read
  element 1 as a step of the path (they fell to the generic list index,
  `(tree->>'rows')[1 + 1].a->>'b'` on PostgreSQL, which is not valid SQL).
- `has(tree.rows[0].b)`, a key read directly off a list element, tests the
  path (`tree->'rows'->0->'b' IS NOT NULL`; it was `->>0`, text, on
  PostgreSQL, and MySQL read the element as text too).
  It fails with `unsupported-dialect-feature` on Spark.
- `has()` of a key of a loop element over a JSON list tests on SQLite that
  the element is an object first (`CASE WHEN r.type = 'object' THEN ...
  END`), as `json_each` gives a string holding JSON text as that text. On
  Spark, which reads the elements as `ARRAY<STRING>`, it fails with
  `unsupported-dialect-feature` (8 earlier Spark forms).
- Spark's `from_json` whose outermost field is `_corrupt_record` names the
  corrupt-record column `-` (`map('columnNameOfCorruptRecord', '-')`), as
  `from_json` refuses that field otherwise.
- Membership in the element of a comprehension over a JSON list itself
  (`tree.rows.exists(r, "q" in r)`) reads the element as JSON and takes the
  `CASE` on its JSON type; it read the element as text
  (`jsonb_array_elements_text`, `'q' = ANY(r)`). SQLite tests the element's
  type by `json_each`'s `type` column, since `json_type(r.value)` reparses a
  string element: a plain string aborted the query (`malformed JSON`) and a
  string holding an object's JSON matched. Spark refuses it with
  `unsupported-dialect-feature`, as it refuses `has()` of a key of one. A
  path below the element keeps its form.
- A value sought that names a bare column of `json_each`'s (`key`, `value`,
  ...), as `key in page` does with an outer column `key`, is compared
  outside the `json_each` subquery on SQLite and DuckDB
  (`COALESCE(key IN (SELECT key FROM json_each(page) WHERE key IS NOT
  NULL), FALSE)`, a NULL value not found, as under `EXISTS`); inside it,
  `WHERE key = key` read `json_each`'s own column and matched every
  non-empty object.
- A JSON column itself as a list index (`tree.labels[t.n]`) fails with
  `unsupported-dialect-feature`; it fell to the generic list index,
  `(tree->>'labels')[t.n + 1]`, which is not valid SQL.
- An index read from a JSON value whose type is declared int
  (`tree.labels[string_int_map.one]`) is read as a JSON number, checked and
  cast, as a `dyn` one is; an int computed from a JSON number is cast to an
  int once bounded. BigQuery's `SAFE_OFFSET` got a FLOAT64, and Spark's path
  `$.labels[1.0]` read nothing.
- Some OpenSearch refusals carry a new message (same error kind):
  membership in a JSON value, `has()` and `size()` after a list index.

## [0.18.0] - 2027-01-01

### Security

- A string key shaped like a list index, `tree.a["[0]') IS NULL OR 1=1 --
  ]"].b`, was taken for one and written unescaped into the JSON path
  (`json_extract(tree, '$.a[0]') IS NULL OR 1=1 -- ].b')` on SQLite, which
  selects every row), on every dialect but OpenSearch. This came with the
  list-index steps below and was never released. A path step now has a
  type, a key or a list index, and an index is never encoded as text. Each
  string key of a JSON chain is checked as a plain name before it becomes a
  field, so a key holding brackets, quotes, `$`, `.`, `\`, a backtick or a
  newline fails with `invalid-field-name`, inline and parameterized. Only
  verified integer indexes are written as they are.

### Changed

- `has(x[i].f)` and `!has(x[i].f)`, a key read directly off an element of a
  list held in JSON, fail with `unsupported-dialect-feature` on Spark: its
  form listed the keys of a string element holding an object
  (`"{\"b\":null}"`). `has(x[i].a.b)` keeps its form.

- The conformance suite is v0.33.0 (781 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 272 failing
  units in 65 cases, all fixed below.
- Chains on loop elements (SPEC.md, "JSON key chains"): an iteration
  variable over a list held in JSON is a JSON value, so `v["k"]`,
  `i["sku"].code` and `v["a"].b` give the SQL of `v.k`, `i.sku.code` and
  `v.a.b` under `exists()`, `all()`, `exists_one()` and `filter()`, in
  every context: `has()`, `size()`, `in`, the JSON-null test and the
  numeric cast, and OpenSearch's `nested(...)`. A variable over a list
  that is not held in JSON keeps its form, even named like a JSON variable.
- A list index between keys is a step of the one JSON path:
  `tree.rows[0].a.b` is `tree->'rows'->0->'a'->>'b'` on PostgreSQL,
  `'$.rows[0].a.b'` on MySQL, SQLite, BigQuery and Spark, and
  `tree->'rows'->0->'a'->>'b'` on DuckDB, in every context, a second index
  after the keys included. Before, the keys after the index were written
  bare (`tree->'rows'->>0.a->>'b'`). MySQL reads such a path only where
  each list it indexes is an array (`CASE WHEN JSON_TYPE(tree->'$.rows') =
  'ARRAY' THEN ... END`). OpenSearch fails with
  `unsupported-dialect-feature`. Each index counts one level of depth.
- `has()` where CEL fails matches no row: away from the top a JSON
  `has()` is `CASE WHEN <parent is an object> THEN <form> END`, so `!has()`
  no longer selects rows whose parent is missing, not an object, or whose
  column is NULL. PostgreSQL's one-key `has()` is `x->'k' IS NOT NULL` on
  `jsonb` too (was `x ? 'k'`, true of a list holding `"k"`), and `has()`
  after a list index the `->` chain. Spark's `has()` of a path is
  `map_contains_key(from_json(x, 'STRUCT<...>')...)`, which is NULL
  where the parent is not an object (a string holding JSON included);
  after a list index it parses only the element.

## [0.17.0] - 2027-01-01

### Changed

- The conformance suite is v0.32.0 (708 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 185 failing
  units in 32 cases, all fixed below.
- A string index of a JSON value is the field of its name (SPEC.md, "JSON
  key chains"): `tree["a"]["b"]`, `tree.a["b"]`, `tree["a"].b` and
  `product.metadata["specs"].color` give the SQL of the field chain
  `tree.a.b` in every context, on JSON variables, `dyn` variables and
  schema JSON columns: the JSON-null test under `!=` and negation
  (`t.doc["k"] != "v"` included), the numeric cast, the `has()` forms that
  tell a JSON null from a missing key, `size()` and `in` of a JSON list, and
  OpenSearch `exists()` over a chain. An index after a numeric index
  (`t.rows[0]["a"]`) keeps its form.
- A key of a `dyn` JSON variable (`tree.a.b`) is a `dyn` value: `!=` takes
  the JSON-null test, a comparison with a number the cast, and `size()` and
  `in` read it as a JSON list.
- BigQuery writes a list index after a chain in the one path:
  `JSON_VALUE(tree, '$.a.labels[0]')`, not
  `JSON_VALUE(JSON_QUERY(tree, '$.a'), '$.labels[0]')`.
- Each step of a chain of fields or indexes counts one level toward the
  depth limit, also when the chain is written as one JSON path (SPEC.md,
  "Limits", "Steps of a chain"): `tree.a…a == "x"` converts with 98 keys
  and fails with `limit-exceeded` with 99, in both forms. Before, a JSON
  chain of any length converted.

## [0.16.0] - 2027-01-01

### Changed

- The conformance suite is v0.31.0 (655 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 32 failing units
  in 8 cases, all fixed below.
- A JSON key is no longer checked against the dialect's reserved words or a
  length limit on the six SQL dialects: it is data inside a quoted path
  (`page.update`, `page["select"]`, `product.metadata.specs.lateral` now
  convert on MySQL, SQLite, DuckDB, BigQuery, PostgreSQL and Spark). It must
  still be a plain name. OpenSearch, which writes a key bare, checks it as a
  field name, as before.
- A column or field name meets its dialect's own length limit: PostgreSQL
  63, MySQL 64, BigQuery 300, OpenSearch 50,000, none on SQLite, DuckDB and
  Spark. Before, 63 on every dialect but OpenSearch (and 128 on Spark for a
  nested field).
- A string index of a non-JSON value (`m["key"]`), written bare, is checked
  as a field name.
- A JSON column of a table, written bare (`t.col`), is a column name: it
  meets the dialect's reserved words and column-name limit in every form,
  `has(t.col.a.b)` included (before, that form wrote the column unchecked).
- A string index into a table's JSON column is a JSON path:
  `t.doc["k"] == "v"` is `t.doc->>'k' = 'v'` on PostgreSQL (before,
  `t.doc.k = 'v'`), and `t["doc"].k` and `t.doc["k"].j` likewise.

## [0.15.0] - 2026-12-31

### Changed

- The conformance suite is v0.30.0 (644 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 23 failing units
  in 14 cases, all fixed below.
- An iteration variable is checked before a comprehension over an empty
  literal list is folded to a constant: `[].exists(user, true)`,
  `[].all(user, false)` and `size([].map(user, user + "!")) == 0` now fail
  with `invalid-field-name` on PostgreSQL and Spark (before, `FALSE`, `TRUE`
  and `0 = 0`), and so does a 64-character name on PostgreSQL. The same
  holds for `x in [].map(...)`, an empty `map()`/`filter()` operand of a
  concatenation and an empty conditional branch.
- Each dialect's reserved words are the conformance SPEC's appendix
  "Reserved words", applied to field names, column names, JSON keys and
  iteration variables. Newly refused, among others: `system_user`,
  `lateral`, `verbose` on PostgreSQL; `qualify` on MySQL, DuckDB and
  BigQuery; `score` and 105 more on OpenSearch; `percentile_cont`, `offset`
  on Spark. Now accepted, among others: `update`, `index`, `values` on
  PostgreSQL; `update` on DuckDB and Spark; `hour`, `month`, `year` on Spark
  and OpenSearch; `key`, `action`, `replace`, `plan` and 81 more on SQLite.
  Column names on MySQL, SQLite, DuckDB, BigQuery and Spark were checked
  against a generic list, not the dialect's own; that list is gone.

## [0.14.0] - 2026-12-31

### Changed

- The conformance suite is v0.29.0 (631 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 6 failing units
  in 3 cases, all fixed below.
- An iteration variable is checked where its comprehension binds it against
  the dialect's reserved words as well as its alias limit, whether or not
  the body reads it and whether or not the SQL writes it. `[1, 2].exists(user,
  true)` now fails with `invalid-field-name` on PostgreSQL and Spark (before,
  `... AS user WHERE TRUE` and `user -> TRUE`), and `[1, 2].exists(month,
  true)` on Spark and OpenSearch (before, OpenSearch gave `(1 = 1 OR 1 = 1)`).
  A reserved word the body reads is refused too, never written as
  `AS select`.

## [0.13.0] - 2026-12-30

### Changed

- The conformance suite is v0.28.0 (620 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The text runner passes an
  environment's `column_aliases` to `Options::column_alias`. With that, the
  sync recorded 2 failing units, both fixed below.
- An iteration variable meets the dialect's limit for an alias (PostgreSQL
  63 bytes, MySQL 256, BigQuery 300, none on SQLite, DuckDB and Spark), not
  the column limit. A CEL name past it now fails with `invalid-field-name`
  (before, PostgreSQL got a name it would truncate), and is not renamed
  first.

## [0.12.0] - 2026-12-30

### Changed

- The conformance suite is v0.27.0 (613 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 60 failing units
  in 15 cases, all fixed below.
- **SQL text change:** `==` of two columns, row fields or elements is
  null-safe at the top of the condition too (`IS NOT DISTINCT FROM`, `<=>`,
  `IS`): `name == mark` is `name IS NOT DISTINCT FROM mark`, and an element
  compared with a column at the top of `exists()`, in the `exists_one()`
  count, in `filter()` and in Spark's lambdas is null-safe. A column beside
  a literal or parameter keeps `=`.
- **SQL text change:** on Spark, `filter()` (and the filter of a
  three-argument `map()`) is the single-pass `aggregate()`, and
  `exists_one()` takes its `forall()` guard, whenever the predicate can be
  NULL where CEL fails: anything but boolean literals, `==`/`!=` of
  literals, columns and elements, and `!`, `&&` and `||` of those.
- **SQL text change:** a generated iteration-variable name longer than the
  dialect's identifier limit (PostgreSQL 63 bytes, MySQL 256, BigQuery 300)
  has its base truncated to leave room for the suffix.
- An iteration variable equal, exactly or ignoring case, to the column name
  of a variable read inside it (`Options::column_alias`) is renamed, and
  generated names skip aliased column names.

## [0.11.0] - 2026-12-30

### Changed

- The conformance suite is v0.26.0 (601 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 71 failing units
  in 30 cases, all fixed below.
- **SQL text change:** an iteration variable that differs only in ASCII
  case from a name read inside its comprehension (an outer iteration
  variable or an environment variable) is written as the first free
  generated name, `y_1`, `y_2`, ..., on every dialect:
  `["x"].exists(Y, doc.labels.exists(y, y == Y))` is `... AS y_1 WHERE
  y_1 = Y` on PostgreSQL, where `AS y(y)` hid the outer `Y`.
- **SQL text change:** BigQuery indexes every list with `SAFE_OFFSET`,
  NULL past the end where `OFFSET` aborted the query.
- **SQL text change:** SQLite and Spark read a JSON path of several keys
  as one path, `json_extract(x, '$.a.b')`, `json_type(x, '$.a.b')` and
  `get_json_object(x, '$.a.b')`; the nested calls read a JSON string's text
  as JSON.
- **SQL text change:** over a list of scalars whose predicate compares the
  element with a `dyn` value, `exists()` away from the top is `TRUE IN
  (SELECT p ...)`, `all()` is `FALSE NOT IN (SELECT p ...)`, and
  `exists_one()` takes the form of a list of objects (on Spark too).
- **SQL text change:** on Spark, a `filter()` whose predicate holds the
  two-values JSON-null form, or the JSON-null form beside an operand that
  may fail, is the single-pass `aggregate()`.
- OpenSearch refuses `==` and `!=` of two columns with
  `unsupported-dialect-feature`.

## [0.10.0] - 2026-12-30

### Changed

- The conformance suite is v0.25.0 (590 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 101 failing
  units in 19 cases, all fixed below.
- **SQL text change:** `==` and `!=` of two values that can be null, a
  `dyn` JSON value beside another or beside a column (an element of a list
  of scalars included), compare the nulls first, wherever they are, the
  top included: `CASE WHEN Na OR Nb THEN Na AND Nb ELSE a = b END`, and
  `CASE WHEN Na OR Nb THEN NOT (Na AND Nb) ELSE a != b END`. On Spark the
  JSON null test there is `schema_of_variant(...) = 'VOID'`. OpenSearch
  refuses `==` of two such values at the top too.
- **SQL text change:** beside an operand that may fail but is never null
  (a value of a `map` variable, arithmetic, a call, an index), the JSON-null
  branch of a `dyn` value requires it to be present: `CASE WHEN
  jsonb_typeof(slots->0) = 'null' AND page->>'title' IS NOT NULL THEN TRUE
  ELSE ... END`.
- **SQL text change:** on PostgreSQL the `AS x(x)` collision check compares
  names without regard to ASCII case (an iteration variable `AGE` beside a
  variable `age`, `x` inside `X`). On Spark the `filter()` accumulator is the
  first `__result*__` name free without regard to case.
- `Options::variables`: where no names are given, only the names the
  expression uses (and its enclosing iteration variables) are taken, no
  longer every field of the schemas.
- Naming the Spark accumulator reads each node's names once (memoized),
  and an aliased column the expression never uses no longer makes it walk
  everything below.
- The parser's thread asks for 32 MB of stack on 32-bit targets (64 MB on
  64-bit ones), and where that cannot be had, for what the input needs.

## [0.9.0] - 2026-12-29

### Added

- `Options::variables(names)`: the variables the environment declares, used
  or not. On PostgreSQL a JSON list's iteration variable with one of these
  names names its column, `AS v(v)` (JSON variables and schema fields
  count without it). The conformance runner passes every declared
  variable.

### Changed

- The conformance suite is v0.24.0 (562 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 53 failing
  units in 22 cases, all fixed below. The runner passes a schema column
  with no `type` with an empty type name, not `text`.
- **SQL text change:** on PostgreSQL a JSON list's iteration variable that
  has the name of an enclosing iteration variable names its column too,
  `jsonb_array_elements_text(labels) AS x(x)`, as one named like a variable
  of the environment does.
- **SQL text change:** `==` (below the top) and `!=` of an index into a JSON
  list whose element type is not declared (a `dyn` variable, a repeated
  JSON column with none, a list under a JSON key) test the element for JSON
  null first, as a `dyn` JSON value does: `CASE WHEN jsonb_typeof(slots->0)
  = 'null' THEN TRUE ELSE slots->>0 != 'x' END`.
- **SQL text change:** `all()`, `exists()` below the top and `exists_one()`
  below the top over `map()` or `filter()` of a list that may be NULL are
  guarded by the NULL test of the list it reads, `CASE WHEN labels IS NOT
  NULL THEN ... END`, as over the list itself (not on Spark).
- A repeated JSON column with no element type in a concatenation is refused
  on PostgreSQL, DuckDB, BigQuery and Spark, like a `dyn` variable; MySQL
  still joins JSON arrays. On DuckDB a repeated JSON column of a declared
  type in a concatenation takes no parentheses around its cast,
  `CAST(product.codes AS BIGINT[]) || [1]`.
- **SQL text change:** on Spark the start value of a `filter()` written as
  `aggregate()` is `slice(L, 1, 0)` where nothing says what the elements of
  `L` are (a `dyn` variable, a `dyn` list under a JSON column, a repeated
  JSON column with no element type), and its accumulator is `__result__`
  or, where an identifier of `L` or the predicate, the iteration variable,
  an enclosing iteration variable or a column alias takes that name, the
  first free one of `__result_1__`, `__result_2__`, ...
- The text family of declared column types (`string`, `text`, `varchar`,
  `char`, `character`, `character varying`, `bpchar`, `tinytext`,
  `mediumtext`, `longtext`, `keyword`; any case, any argument in
  parentheses) is one list, used for `+`, lists of strings and JSON element
  types.
- Redundant parentheses do not count toward the depth limit (they never
  did; a test now pins 120 pairs converting on a 2 MB thread).

## [0.8.0] - 2026-12-29

### Changed

- The conformance suite is v0.23.1. **SQL text change:** in the guard of
  membership in a concatenation a BigQuery list column has no NULL test (a
  BigQuery array is never NULL), so only the conditions are tested: `CASE
  adult WHEN TRUE THEN (age > 30) IS NOT NULL WHEN FALSE THEN TRUE END`
  (`arrays/concatenation_nested_conditional_membership_negated`), as in
  `size()` of `filter()` over a conditional.
- The conformance suite is v0.23.0 (538 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 120 failing
  units in 41 cases, all fixed below. The runner names a `dyn` variable to
  the JSON-variables option, as it names a `map<K,V>` variable.
- **SQL text change:** a `dyn` JSON variable (a JSON variable given with no
  value type) used as a list is read as a JSON list under a key is, with
  the column in place of the path: `'z' = ANY(ARRAY(SELECT
  jsonb_array_elements_text(labels)))`, guarded below `NOT`; comprehensions
  range over it as over any JSON list; `labels[0]` is `labels->>0`. An
  index into a JSON list whose element type is not declared (a `dyn`
  variable, a repeated JSON column with none) is a JSON number compared
  with a number, `(ranks->>0)::numeric > 2`, and text compared with a
  string; a repeated JSON column is indexed as JSON, `product.keywords->>0`.
- **SQL text change:** a JSON list of declared numbers (`list<int>`,
  `list<double>`) is a typed native array in membership and in a
  concatenation: `CAST(ARRAY(SELECT jsonb_array_elements_text(x)) AS
  BIGINT[])`, `CAST(x AS BIGINT[])`, `ARRAY(SELECT CAST(e AS INT64) FROM
  UNNEST(JSON_VALUE_ARRAY(x)) AS e)`, `from_json(x, 'ARRAY<BIGINT>')`.
  Before, those concatenations were refused. A `dyn` variable in a
  concatenation is refused on PostgreSQL, DuckDB, BigQuery and Spark.
- **SQL text change:** a comprehension's list is read in the scope around
  it, so an iteration variable named like a JSON variable no longer hides
  it there; on PostgreSQL a JSON list's alias names the column too where
  the variable has the name of an environment variable, `AS page(page)`.
- **SQL text change:** DuckDB duration accessors are `epoch_us(d) // N`,
  exact where `EXTRACT(EPOCH ...)` lost a millisecond, and in parentheses
  as an operand of arithmetic. A JSON uint keeps its exact division
  through `+`, `-` and `*`: `DIV(CAST(x->>'big' AS NUMERIC) - 1, 2)`,
  refused on Spark.
- **SQL text change:** `+` is concatenation where an operand is a column
  declared with a text type or a JSON value declared `string`:
  `name || (page->>'title')`. On MySQL an element of a list of strings is
  read as text: `string_list->>'$[0]'` for a list column at a literal
  index, `JSON_UNQUOTE(JSON_EXTRACT(...))` otherwise, and for an index
  that is an operand of a string concatenation.
- **SQL text change:** `(ARRAY[ARRAY['a']])[1][1]` on PostgreSQL; a literal
  list of lists is refused on BigQuery. An empty list that is a branch of
  a conditional is `'{}'` on PostgreSQL. On DuckDB a JSON list cast is parenthesized as an operand
  of `||`, and a chain's own parentheses serve the `::DOUBLE` cast.
- **SQL text change:** a Spark `filter()` whose predicate can fail is
  `aggregate(L, CAST(array() AS ARRAY<T>), (__result__, x) -> CASE p WHEN
  TRUE THEN concat(__result__, array(x)) WHEN FALSE THEN __result__ END)`,
  `L` and `p` each written once, so nested filters grow linearly.
- **SQL text change:** membership in a conditional of lists puts the
  `CASE` in parentheses, `'u' = ANY((CASE ... END))`, and is refused on
  OpenSearch at any depth. In the parameterized conversion the bound
  string and bytes values count toward the output length limit, so a
  70,000-character literal is `limit-exceeded` there too.

### Fixed

- Deeply nested input no longer overflows the stack. The cel crate's parser
  overflowed a 2 MB thread (the default for a spawned thread) at about a
  dozen nested brackets in a debug build, and at about 250 in a release
  build, before the depth limit was reached. Source text whose brackets
  nest more than 150 deep is now refused with `limit-exceeded` before it
  is parsed, the parser's own recursion limit is reported as
  `limit-exceeded` rather than `parse`, and input with more than 3 levels
  of brackets or more than 16 conditionals is parsed on a thread of its own
  with a 64 MB stack (reserved, not committed), so the result is the same
  in any build profile and on any caller's stack. A panic in the parser is
  a `parse` error.
- **SQL text change:** `+` of a number given by a call on a string is
  addition, not string concatenation: `duration("90m").getMinutes() + 1`
  is `TRUNC(EXTRACT(EPOCH FROM INTERVAL '90 MINUTE') / 60) + 1` on
  PostgreSQL, not `... || 1`, and not `concat(...)` on Spark. `+` is string
  concatenation where an operand may give a string: a string literal,
  `string(x)` or a string method (`lowerAscii()`, `trim()`, ...), or a
  conditional or concatenation with one; a string literal inside an
  accessor, `size()`, `int()`, `uint()`, `double()`, `bool()`,
  `timestamp()`, `duration()`, `indexOf()`, `lastIndexOf()`, a comparison,
  a comprehension, a conditional's condition or an index key no longer
  counts. `string(x) + name` and `name.lowerAscii() + name` now
  concatenate too. An index is a string where its list's elements may be:
  `split()`, a list literal holding a string, a list column or JSON list of
  strings (a JSON variable declared `list<string>` too), `filter()` of one,
  `map()` whose transform may give a string or is its iteration variable
  over one, an element of a literal list of such lists, or a concatenation
  or conditional of these; so `string_list[0] + name` and
  `["a"].filter(x, true)[0] + name` concatenate, and `scores[0] + age`
  adds. An iteration variable hides a JSON variable or column of its name
  while its transform is read.

## [0.7.0] - 2026-12-29

### Changed

- The conformance suite is v0.22.1 (481 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The v0.22.0 sync recorded 143
  failing units in 51 cases, all fixed below; v0.22.1 changed 21 cases to
  the guarded form the library already wrote.
- **SQL text change:** NULL lists in a concatenation (SPEC.md, "NULL lists
  in a concatenation"). On PostgreSQL `a + b` is `CASE WHEN T(a) AND T(b)
  THEN a || b END`, `T` the NULL test of each list (none for a literal);
  on MySQL and DuckDB a `map()`/`filter()` operand of `+`, or such a branch
  of a conditional operand, is guarded in place (MySQL inside
  `COALESCE(..., JSON_ARRAY())`); `size()` of `map()`/`filter()` over a
  conditional or a concatenation is guarded by its NULL test. An empty
  literal operand of `+` is left out on every dialect, so `l + []` works on
  SQLite too.
- **SQL text change:** lists of lists. `size()` of a column of lists is
  `COALESCE(ARRAY_LENGTH(x, 1), CARDINALITY(x))` on PostgreSQL; BigQuery
  refuses a list of lists with `unsupported-dialect-feature`.
- **SQL text change:** a repeated JSON field of a row-typed variable
  (`product.notes`) is guarded as a list column is: `all()`, `exists()` and
  `exists_one()` away from the top, and membership away from the top on
  PostgreSQL, SQLite, DuckDB and BigQuery. OpenSearch refuses a negated
  `exists()` over one.
- **SQL text change:** a JSON uint is cast to an exact type wherever it is
  used: `NUMERIC` (PostgreSQL, BigQuery), `UNSIGNED` (MySQL), `UBIGINT`
  (DuckDB), `DECIMAL(20, 0)` (Spark). `/` with one is `DIV(a, b)` on
  PostgreSQL and refused on Spark; SQLite and OpenSearch refuse JSON uints.
  A uint literal above 2^63 - 1 is `NUMERIC '...'` on BigQuery.
- **SQL text change on SQLite:** `%` is the modulo operator everywhere
  (`MOD()` is a REAL, wrong above 2^53).
- **SQL text change:** duration accessors are totals: `TRUNC(EXTRACT(EPOCH
  FROM d) / n)` on PostgreSQL and DuckDB, `DIV(UNIX_MICROS(TIMESTAMP_MICROS(0)
  + d), n)` on BigQuery, `unix_micros(timestamp_micros(0) + d) div n` on
  Spark; refused on MySQL, SQLite and OpenSearch.
- **SQL text change on Spark:** a list index is `get(L, i)` (needs Spark
  3.4); a zone accessor reads `from_utc_timestamp(ts, zone)`; a `filter()`
  whose predicate can fail is `CASE WHEN forall(L, x -> (p) IS NOT NULL)
  THEN filter(L, x -> p) END`, binding its parameters twice; a field of a
  row element has the failure test `r IS NOT NULL`.
- **SQL text change:** `NOT` as an operand of a comparison is
  parenthesized (`active = (NOT adult)`; OpenSearch `active = (adult =
  false)`), and an int index into a list read from a JSON key is part of
  the path (`doc->'labels'->>0` on PostgreSQL, `'$.labels[0]'` elsewhere).
- The rows runner takes engine image tags from
  `CEL2SQL_CONFORMANCE_<ENGINE>_VERSION` (PostgreSQL, MySQL, OpenSearch)
  when the `CEL2SQL_RS_*_IMAGE` variables are not set, and the text runner
  builds the suite's `unsigned` and `row-lists` environments.

## [0.6.0] - 2026-12-29

### Changed

- The conformance suite is v0.21.0 (442 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 127 failing
  units, all fixed below.
- **SQL text change:** CEL's `/` between ints truncates toward zero: `DIV`
  on MySQL, `//` on DuckDB, `DIV(a, b)` on BigQuery, `div` on Spark (`/`
  elsewhere). `%` is `%` on OpenSearch, whose `MOD()` takes the sign of
  the divisor. A divisor that is not an int literal is `NULLIF(d, 0)`; a
  literal 0 divisor fails with `invalid-arguments`.
- **SQL text change:** a JSON int (a value of a `map<string,int>`
  variable) in integer `/` or `%`, or in the argument of `timestamp()`, is
  cast to the integer type (`CAST(x->>'k' AS BIGINT)`); a JSON uint to the
  unsigned type on MySQL (`UNSIGNED`) and DuckDB (`UBIGINT`). On
  PostgreSQL a timestamp accessor in integer `/` or `%` is cast to
  `BIGINT`, as `EXTRACT` is a numeric that `/` divides exactly.
- **SQL text change on MySQL:** `timestamp(n)` is `TIMESTAMP '1970-01-01
  00:00:00' + INTERVAL n SECOND`, which is the UTC instant in any session
  time zone and right for a negative `n` (`FROM_UNIXTIME` was neither).
- **SQL text change:** `size()` of `map()`/`filter()` is guarded over a
  repeated JSON column and a split as well, on BigQuery too. `size(a + b)`
  has no `COALESCE` (`CARDINALITY` on PostgreSQL), and `size([])` is `0`
  on every dialect, OpenSearch included.
- **SQL text change:** a timestamp moved by a sum or difference of
  durations moves by each in turn with its sign (`x - (d1 + d2)` was
  written as `x - d1 + d2`); nested `TIMESTAMP_SUB`/`DATE_SUB` on BigQuery
  and OpenSearch, one modifier per duration on SQLite. A conditional
  duration is a parenthesized interval value (`TIMESTAMP + INTERVAL` on
  BigQuery) and fails with `unsupported-dialect-feature` on MySQL. A
  duration in `in` fails with `unsupported-dialect-feature` on MySQL,
  SQLite and OpenSearch.
- **SQL text change on Spark:** an element compared by `!=` anywhere, or by
  `==` inside an `exists()` away from the top, any `forall()` or a lambda
  inside one, is `<=>`, and where the other operand may fail in CEL it is
  `CASE WHEN F(e) THEN x <=> e END` (SPEC.md's failure test). A field of
  a row-typed element takes no test, and a `!` condition is parenthesized
  in its test.
- `size(a + b)` of nested lists counts the first dimension on PostgreSQL
  (`CARDINALITY` counts every element); on MySQL an empty `map()`/`filter()`
  in a concatenation is `JSON_ARRAY()`, not NULL. SQLite's `MOD()`, a REAL,
  is cast to `INTEGER` as an operand of integer `/`. A conditional of JSON
  ints keeps the integer cast in its branches, and a conditional of
  durations in `in` fails on MySQL, SQLite and OpenSearch.

## [0.5.0] - 2026-12-28

### Changed

- The conformance suite is v0.20.0 (405 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 87 failing
  units, all fixed below.
- **SQL text change:** `timestamp(n)` of an int (an int or uint literal,
  `int(x)`, a column declared with an integer type, or arithmetic of those)
  is `n` seconds after the Unix epoch: PostgreSQL and DuckDB
  `to_timestamp(n)`, MySQL and OpenSearch `FROM_UNIXTIME(n)`, SQLite
  `datetime(n, 'unixepoch')` (`julianday(n, 'unixepoch')` in a comparison),
  BigQuery `TIMESTAMP_SECONDS(n)`; Spark keeps `CAST(n AS TIMESTAMP)`. The
  cast for a string it was fails or is NULL on every engine but Spark.
  `FROM_UNIXTIME` is NULL for a negative `n`.
- **SQL text change on Spark:** every list length is `array_size(...)`
  (list columns, lists in JSON, `split()`, `filter()`/`transform()`), as
  `size()` is -1 for a NULL array without ANSI mode, so `size(l) < 1`
  selected a NULL list. Needs Spark 3.3 or later. `exists_one()` no longer
  takes a list guard.
- **SQL text change on Spark:** inside an `exists()` away from the top, the
  element compared with any expression is null-safe
  (`x <=> concat(name, '!')`), not only with a literal, a parameter or a
  column.
- **SQL text change:** on PostgreSQL, MySQL, SQLite and DuckDB, `size()` of
  `map()` or `filter()` over a list that may be NULL is
  `CASE WHEN L IS NOT NULL THEN <length> END`: the subquery over a NULL list
  gave 0, where CEL fails.
- **SQL text change on BigQuery:** a timestamp plus or minus `interval()` is
  `created_at + INTERVAL 1 HOUR` (was `TIMESTAMP_ADD`), and timestamp −
  timestamp is `updated_at - created_at` (was
  `TIMESTAMP_SUB(updated_at, created_at)`, which BigQuery rejects).
- **Newly refused with `UnsupportedDialectFeature`** on MySQL, SQLite and
  OpenSearch: a duration outside timestamp arithmetic, a comparison with a
  `duration()` operand (`duration("10s") > duration("9s")`) or the
  difference of two timestamps (`updated_at - created_at`), whatever the
  precision. None of the three has an interval value that compares by
  length. PostgreSQL, DuckDB, BigQuery and Spark compare intervals.
- **Fixed:** a timestamp minus a shifted timestamp,
  `updated_at - (created_at + duration("1h"))`, is a timestamp difference:
  `updated_at - (created_at + INTERVAL '1 HOUR')` (the parentheses were
  dropped on PostgreSQL, DuckDB and Spark, changing the value), BigQuery
  `updated_at - (TIMESTAMP_ADD(...))`, refused on MySQL, SQLite and
  OpenSearch.
- **Fixed:** `size()` of a `map()`/`filter()` chain is guarded on the list it
  starts from, `CASE WHEN t.arr IS NOT NULL THEN ... END`.
- **Fixed:** a compound duration, `duration("10s") + duration("1s")`, a
  difference or negation of durations, or a timestamp difference plus a
  duration, is a duration value: refused in a comparison on MySQL, SQLite
  and OpenSearch, as `duration()` alone was.
- **Fixed:** a chain of timestamp shifts, `created_at + duration("1h") +
  duration("1h") + ...`, is read in polynomial time (it was exponential: 4 s
  for 18 shifts).
- **Fixed:** `timestamp(n)` of `size(x)`, `x.size()` or a timestamp accessor
  (`x.getSeconds()`, ...) is seconds after the epoch, as of any other int.
- **Fixed (Spark, BigQuery):** `exists_one()` as an operand of a comparison
  is parenthesized: `active = (array_size(filter(...)) = 1)`, not
  `active = array_size(filter(...)) = 1` (BigQuery's unguarded
  `(SELECT COUNT(*) ...) = 1` likewise).
- **Fixed (Spark):** the length of a computed list is `array_size(...)`
  without `COALESCE(..., 0)`, so a NULL list stays NULL.
- **Fixed:** `size(c ? a : b)` of lists is
  `CASE c WHEN TRUE THEN size(a) WHEN FALSE THEN size(b) END`, each branch in
  its own `size()` form: NULL for a NULL condition or a NULL list column, 0
  for an empty list (an empty literal is `0`; an empty `map()`/`filter()`
  through `COALESCE`), the first dimension of a nested list. It was the
  length of the `CASE` (`COALESCE(..., 0)`, so 0 where CEL fails;
  `ARRAY[]` did not parse on PostgreSQL), and on Spark `LENGTH(...)`, the
  string length.
- **Fixed:** `timestamp(c ? 1704067200 : 1704153600)`, a conditional whose
  branches are both ints, is seconds after the epoch.
- **Fixed (Spark):** the element of an `exists()` away from the top is
  compared null-safely in its predicate only: not in a receiver lambda that
  binds the same name (`![null].map(x, x == name + "!").exists(x, !x)` had
  `<=>` inside `transform`), and an inner lambda rebinding the name shadows
  it.

## [0.4.0] - 2026-12-28

### Changed

- The conformance suite is v0.19.0 (389 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 91 failing
  units, all fixed below.
- **SQL text change on Spark:** every comprehension is a higher-order
  function: `exists(L, x -> p)`, `forall(L, x -> p)`,
  `size(filter(L, x -> p)) = 1`, `transform(L, x -> e)` and
  `filter(L, x -> p)`, a list held in JSON as `from_json(..., 'ARRAY<STRING>')`.
  The subquery over `EXPLODE` it was does not run on Spark. `exists()` and
  `forall()` are NULL for a NULL array and take no list guard; away from
  the top the predicate of `exists()` is null-safe (`x <=> v`);
  `exists_one()` keeps its guard away from the top, and over a list of
  objects is `CASE WHEN forall(L, x -> (p) IS NOT NULL) THEN ... END`.
  `size()` of `map()`/`filter()` has no `COALESCE`.
- **SQL text change:** `timestamp(x)` of a timestamp is `x` on every
  dialect (was a cast; MySQL's `CAST(x AS DATETIME)` rounded the fraction).
  On MySQL `timestamp(x)` of a non-literal string is
  `CAST(x AS DATETIME(6))` (was `DATETIME`, which drops the fraction).
- **SQL text change on SQLite:** timestamp arithmetic outside a comparison
  (the operand of an accessor) is `strftime('%Y-%m-%d %H:%M:%f', x, m)`,
  one call per move, whatever `x` and `m` are: `datetime(x, m)` dropped
  the fraction of `x`, so `(updated_at + duration("1h")).getMilliseconds()`
  was 0. The `replace(strftime(...), '.000', '')` form is gone. A date, time
  or datetime keeps `date()`, `time()` and `datetime()`.
- **Newly refused with `UnsupportedDialectFeature`:** a duration that is
  not a whole number of microseconds, such as `duration("1ns")`, on every
  dialect (it was `INTERVAL 0 MICROSECOND` or `1 NANOSECOND`, which add
  nothing), and on SQLite, which computes to the millisecond, one that is
  not a whole number of milliseconds, such as `duration("1500us")`.

### Fixed

- SQLite: in a `julianday()` comparison, `timestamp(ts)` of a timestamp
  around or between moves is stepped through:
  `timestamp(created_at + duration("1s")) == ...` was
  `julianday(datetime(created_at, '+1 seconds'))`, which dropped the
  fraction, and is `julianday(created_at, '+1 seconds')`.
- SQLite: a `julianday()` comparison operand counts toward `max_depth` as
  the normal visitor does, each move or identity cast stepped through one
  level: `created_at + duration("1s") == updated_at` passed with
  `max_depth(2)`, where PostgreSQL needs 3.

## [0.3.0] - 2026-12-28

### Changed

- The conformance suite is v0.18.0 (379 cases); every case passes on all
  seven dialects (`gaps.yaml` is empty). The sync recorded 38 failing
  units (28 real defects, 10 text-only), all fixed below.
- **SQL text change on SQLite:** every comparison of two timestamps (`==`,
  `!=`, `<`, `<=`, `>`, `>=`) compares the `julianday()` of each side: a
  column `julianday(x)`, a literal `julianday('2024-...Z')` as written,
  `timestamp(s)` of any other string `julianday(s)`, a timestamp plus or minus durations `julianday(x, '-1 hours', ...)`, bound
  as `julianday(?)`. It was the bare column against `datetime('...')` or
  `strftime('%Y-%m-%d %H:%M:%f', '...')`, and `datetime(x, m)` for
  arithmetic. The null-safe forms apply to the two `julianday()` values.
  Outside a comparison (under an accessor) the `datetime()` and
  `strftime()` forms remain. A `julianday()` comparison cannot use a plain
  index on the column; an index on `julianday(column)` serves it.
- **Newly refused with `InvalidRegex`:** on every dialect a pattern that
  does not compile as RE2 (a port of Go's `regexp/syntax` checks,
  `src/re2.rs`), such as `([a[b]c)]+)+b`, `a++`, `(?>a)`, `\Z` or
  `a{1001}`, and a backreference `\1` to `\9` (`\12` too, an octal
  escape in RE2 and a backreference elsewhere); on MySQL, Spark and
  OpenSearch a `[` inside a bracket expression (a POSIX class such as
  `[[:alpha:]]` included) or `&&` in one, which ICU and Java read as a
  nested class and an intersection. Write `\[` for a literal bracket.

### Fixed

- SQLite: comparisons of timestamps with a fraction of a second selected
  the wrong rows. Text compares as time only when both sides have as many
  fraction digits (`'...07.1'` is less than `'...07.100'` as text), and
  `datetime(x, m)` dropped the fraction of `x`, so
  `updated_at == timestamp("2024-05-01T08:00:07.100Z")` did not select a
  row stored as `2024-05-01 08:00:07.1`.
- SQLite: in a comparison of two timestamps, `timestamp(s)` of a string
  that is not a literal is `julianday(s[, m...])`, as a literal is; it was
  `julianday(datetime(s))`, and `datetime()` drops a fraction of a second,
  so `["2024-05-01T08:00:07.100Z"].exists(s, timestamp(s) == updated_at)`
  selected the row stored as `08:00:07`, not `08:00:07.1`. Outside a
  comparison `timestamp(s)` keeps `datetime(s)`.
- SQLite: outside a comparison, arithmetic by a duration with a fraction
  of a second is `strftime('%Y-%m-%d %H:%M:%f', x, '+0.1 seconds')`;
  `datetime()` added the fraction and dropped it, so
  `(updated_at + duration("100ms")).getMilliseconds()` was 0. A duration
  under a second is written in the fewest digits (`'+0.000002 seconds'`,
  was `'+2e-06 seconds'`).
- MySQL: a duration of milliseconds is `INTERVAL n MICROSECOND`
  (`INTERVAL 100000 MICROSECOND`); `INTERVAL 100 MILLISECOND` is a syntax
  error on 8.0 and 8.4.

## [0.2.0] - 2026-12-27

### Changed

- The conformance suite is v0.17.0; every case passes on all seven
  dialects (`gaps.yaml` is empty).
- A regular expression reaches the engine as written: `(?:` is no longer
  rewritten to `(` on PostgreSQL, MySQL, DuckDB or BigQuery. Only
  PostgreSQL rewrites the Perl class escapes (`\d`, `\w`, `\s`, their
  negations, `\b` to `\y`, `\B` to `\Y`), and never inside a bracket
  expression, another escape or `\Q...\E`.

### Fixed

- MySQL: `timestamp()` of a literal with a fraction of a second is
  `CAST(s AS DATETIME(6))`; `DATETIME` rounded the fraction away, so
  `created_at == timestamp("...07.123Z")` selected nothing and
  `getMilliseconds()` of the literal was 0.
- BigQuery and Spark: `has()` of a JSON key is true for a key whose value
  is JSON null, an object or an array: `JSON_QUERY(x, '$.a.b') IS NOT NULL`
  and `array_contains(json_object_keys(...), 'k')`, in place of
  `JSON_VALUE(...)` and `get_json_object(...) IS NOT NULL`, also under a
  comprehension.
- The ReDoS guard reads each bracket expression (a `]` first in the set or
  after `[^` is a member, as is `[:alpha:]`), escape (with the braces of
  `\p{..}` and `\x{..}`) and `\Q...\E` as one character. It read a `)`,
  `|` or quantifier inside `[...]` as syntax, so `([)*a]+)+b`,
  `(?:[)*a]+)+b`, `([^)]+)+b`, `([]a)]+)+b`, `([^])a]+)+b`,
  `([[:alpha:])]+)+b`, `([\])a]+)+b` and `(a|[)a])*b` converted, though
  they repeat a quantified group (catastrophic on a backtracking engine);
  they are now `InvalidRegex` on every dialect. A `+`, `(` or `{` that is a
  member of a set or part of an escape is no longer refused either:
  `([+])+`, `(\p{L})+`, `\++` and `[(?=]x` convert.
- PostgreSQL, MySQL, DuckDB, BigQuery and OpenSearch: the nested-quantifier
  check sees a quantifier anywhere in a repeated group, not only right
  before its `)`, so `(a+a)+b`, `(a*b)*c` and `(?:a+b)+` are refused; and a
  quantified alternation, `(a|b)*` or `(a|b)+`, is refused, as on Spark and
  in the other libraries of the family.
- The quantified-alternation check (common and Spark) follows nested
  groups. It saw a `|` only in a group with no `)` between the `|` and the
  quantified `)`, so `(a|(aa))+b`, `((aa)|a)+b`, `(x(a|aa))+b`,
  `(a|(?:aa))+b`, `(?:a|(?:aa))*b`, `(?:(?:aa)|a)+b`, `(a|(?:aa)){1,}b`,
  `(a|aa){2,}b` and `(a|aa){2,5}b` converted, though each tries every split
  of a run of `a`; they are now `InvalidRegex` on every dialect. A group
  holding a `|` at its own level or in a nested group is refused when
  followed by `*`, `+`, `{n,}` or `{n,m}`; an exact `{n}` and `?` are
  bounded, so `(a|b){3}` and `(a|b)?` still convert, as do `a|b+`,
  `(?:a|b)c+`, `((a)(b))+`, `([|]a)+` and `(\|a)+`.
- The regex guard refuses what the engines read differently. A standalone
  inline flag group is allowed only at the start of the pattern:
  `abc(?i)`, `(a+)(?i)+b` and `(a|aa)(?i)+b` are `InvalidRegex` (RE2
  attaches the `+` to the group before the flag, making `(a+)+b`; Spark
  converted these). Extended mode `(?x)`, alone or combined, is refused on
  every dialect. A count with a leading zero or a space, `(a|b){01,2}` or
  `{1, }`, is refused on every dialect. Any other brace that opens no
  count, such as `(a{x}b)+` or `(a|b){red,blue}`, is literal text on
  DuckDB and BigQuery (RE2) and, before a non-digit, on PostgreSQL; MySQL
  (ICU), Spark and OpenSearch (Java) reject it at query time, so it is
  now `InvalidRegex` there, as is `a{2,x}` on PostgreSQL.
- SQLite: arithmetic on a timestamp literal with a fraction of a second
  keeps the fraction: `timestamp("2024-03-08T15:25:07.500Z") +
  duration("1s")` is `strftime('%Y-%m-%d %H:%M:%f',
  strftime('%Y-%m-%d %H:%M:%f', '2024-03-08T15:25:07.500Z'), '+1 seconds')`,
  for an interval on a timestamp too, where `datetime(x, m)` dropped the
  fraction and the sum equalled no literal with one. Where the modifier
  may land on a whole second (a duration of milliseconds, `'+0.5 seconds'`,
  or an interval whose quantity is not an integer literal) the sum is
  `replace(strftime(...), '.000', '')`, which equals a whole-second literal.
  Arithmetic on anything else keeps `datetime(x, m)`.

## [0.1.0] - 2026-12-21

### Added

- `convert` and `convert_parameterized`: CEL to SQL `WHERE` conditions, with
  `Options` (dialect, schemas, JSON variables, column aliases, depth and
  output limits, the first placeholder number, schema validation).
- The PostgreSQL dialect.
- `Schema` and `FieldSchema`, which stand in for a type checker.
- `Error`, whose `kind()` names the conformance suite's error kinds.
- The conformance suite v0.16.0, pinned under `conformance/`, with a text
  runner (`cargo test --test conformance`) that applies `gaps.yaml` and
  checks each claimed capability with a probe.
- The MySQL, SQLite, DuckDB, BigQuery, Spark and OpenSearch dialects. All
  seven pass every case of suite v0.16.0 in SQL text, parameters and error
  kinds (`gaps.yaml` is empty).
- On OpenSearch, `!` pushed down to the leaves of its operand, and
  `exists()` as a predicate on a multi-valued or `nested` field.
- `cel2sql::opensearch_mapping` (feature `opensearch-mapping`, on by
  default): a `Schema` from an OpenSearch index mapping.
- The conformance suite's rows checks (`rows/`, `cargo test -p
  cel2sql-rows`): every case's SQL, inline and with bound parameters, runs
  on the suite's fixtures in PostgreSQL, MySQL, SQLite, DuckDB and
  OpenSearch and selects the expected rows (PostgreSQL 16 and 17, MySQL 8.0
  and 8.4, DuckDB 1.4.5 to 2.0, OpenSearch 3.5.0).
- CI runs the rows checks on PostgreSQL and MySQL containers, SQLite and
  DuckDB, tests without default features and packages the crate; a `v*`
  tag publishes to crates.io and creates the GitHub release.

### Fixed

Behaviour the conformance suite does not assert, where the other libraries
of the family still give SQL that selects other rows:

- MySQL: `double(x)` is `CAST(x AS DOUBLE)` (MySQL 8.0.17 and later), not
  `CAST(x AS DECIMAL)`, which rounds to a whole number; `join()` fails with
  `UnsupportedDialectFeature` instead of giving the JSON text of the list.
- Spark: `split()` escapes the regular expression metacharacters of its
  literal delimiter (`"a.b".split(".")` split at every character), and a
  delimiter that is not a literal fails; a quantified non-capturing group
  such as `(?:ab)+` is no longer refused as a nested quantifier.
- SQLite: `timestamp()` of a literal with milliseconds keeps them
  (`strftime('%Y-%m-%d %H:%M:%f', ...)`; a finer fraction fails), and a
  computed list index is parenthesized inside the JSON path.
- Regular expressions: `(?:` is made a plain group only where it opens a
  group, not inside a bracket expression (`[(?:]`) or after a backslash
  (`\(?:`); on PostgreSQL a class escape inside a bracket expression
  (`[\d.]`) is left for the engine instead of being written as a nested
  bracket expression.
