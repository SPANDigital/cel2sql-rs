//! Behaviour the suite does not assert, executed on the suite's fixtures in
//! the in-memory engines (SQLite and DuckDB): columns compared with columns
//! (SPEC.md leaves a NULL column against another column uncovered), NULL
//! columns under negation, column aliases, bound lists.

#[allow(dead_code)]
#[path = "../../tests/conformance/suite.rs"]
mod suite;

#[allow(dead_code)]
#[path = "rows/engines.rs"]
mod engines;

use cel2sql::{Dialect, FieldSchema, Options, Schema};
use engines::Session;

fn sessions() -> Vec<(Dialect, Session)> {
    vec![
        (Dialect::Sqlite, engines::open_sqlite().unwrap()),
        (Dialect::DuckDb, engines::open_duckdb().unwrap()),
    ]
}

fn people() -> Options {
    Options::new().schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("age", "int"),
            FieldSchema::new("salary", "double"),
            FieldSchema::new("null_var", "text"),
        ]),
    )
}

/// The ids `cel` selects, inline and with bound parameters, on each engine.
fn check(cel: &str, options: Options, want: &[i64]) {
    for (dialect, mut session) in sessions() {
        let options = options.clone().dialect(dialect);
        let sql = cel2sql::convert(cel, &options).unwrap();
        let got = session
            .engine
            .query_ids(&format!("SELECT id FROM people WHERE {sql}"), None)
            .unwrap_or_else(|e| panic!("{dialect:?}: {sql}: {e}"));
        assert_eq!(got, want, "{dialect:?}, inline: {sql}");
        let bound = cel2sql::convert_parameterized(cel, &options).unwrap();
        let got = session
            .engine
            .query_ids(
                &format!("SELECT id FROM people WHERE {}", bound.sql),
                Some(&bound.params),
            )
            .unwrap_or_else(|e| panic!("{dialect:?}: {}: {e}", bound.sql));
        assert_eq!(got, want, "{dialect:?}, bound: {}", bound.sql);
    }
}

#[test]
fn a_column_compared_with_a_column() {
    // Row 29 has no age or salary: the comparison is NULL, not false.
    check("age < salary", people(), &[1, 3, 14]);
    check("!(age >= salary)", people(), &[1, 3, 14]);
}

#[test]
fn a_null_column_is_cels_null_against_another_column() {
    // A NULL column is CEL's null (SPEC.md, "NULL columns"), and `!=` of a
    // column is null-safe against another column too: null_var is NULL on
    // every row but 2, so `null != "Alice"` is true there; on row 29 both
    // are NULL and `null != null` is false.
    let all_but_29: Vec<i64> = (1..=28).collect();
    check("null_var != name", people(), &all_but_29);
    check("!(null_var == name)", people(), &all_but_29);
    check(
        "null_var == null",
        people(),
        &(1..=29).filter(|&i| i != 2).collect::<Vec<_>>(),
    );
}

#[test]
fn negation_keeps_null_rows_out() {
    // Row 29's age is NULL: neither `age > 30` nor its negation selects it.
    let older: Vec<i64> = vec![3, 11, 15, 16, 17, 18, 19, 20, 21, 22];
    let rest: Vec<i64> = (1..=28).filter(|i| !older.contains(i)).collect();
    check("age > 30", people(), &older);
    check("!(age > 30)", people(), &rest);
}

#[test]
fn a_column_alias_names_the_column() {
    check(
        "years >= 40",
        people().column_alias("years", "age"),
        &[3, 11],
    );
}

#[test]
fn a_list_of_bound_strings() {
    check(r#"name in ["Alice", "Bob", "nobody"]"#, people(), &[1, 2]);
    check(
        r#"name.startsWith("a") && age > 30"#,
        people(),
        &[11, 15, 21],
    );
}

#[test]
fn a_computed_list_index_is_one_operand_of_the_path() {
    // On SQLite '$[' || size * 1 || ']' was ('$[' || size) * (1 || ']'), a
    // number, and json_extract failed ("bad JSON path").
    let options = people().schema(
        "people",
        Schema::new(vec![FieldSchema::new("tags", "text").repeated()]),
    );
    check("[10, 20, 30][size(tags) * 1] == 20", options, &[2]);
}

#[test]
fn a_timestamp_literal_keeps_its_milliseconds() {
    // On SQLite datetime() dropped the fraction: the literal was
    // 2024-03-08 15:25:07, and its milliseconds 0.
    let all: Vec<i64> = (1..=29).collect();
    check(
        r#"timestamp("2024-03-08T15:25:07.500Z").getMilliseconds() == 500"#,
        people(),
        &all,
    );
    let options = people().schema(
        "people",
        Schema::new(vec![FieldSchema::new("created_at", "timestamp")]),
    );
    check(
        r#"created_at == timestamp("2024-03-08T15:25:07.123Z")"#,
        options,
        &[23],
    );
}
