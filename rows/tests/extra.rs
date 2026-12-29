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
            FieldSchema::new("created_at", "timestamp"),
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

#[test]
fn arithmetic_on_a_timestamp_literal_keeps_its_fraction() {
    // On SQLite datetime(x, m) dropped the fraction of the literal: the sum
    // equalled no stored value and no literal with that fraction.
    let options = people().schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("id", "int"),
            FieldSchema::new("created_at", "timestamp"),
        ]),
    );
    for (cel, want) in [
        (
            r#"created_at == timestamp("2024-03-08T15:25:06.123Z") + duration("1s")"#,
            &[23][..],
        ),
        (
            r#"created_at == timestamp("2024-03-08T16:25:07.123Z") - duration("1h")"#,
            &[23],
        ),
        (
            r#"created_at == timestamp("2024-03-09T15:25:07.123Z") - interval(1, DAY)"#,
            &[23],
        ),
        (
            r#"timestamp("2024-03-08T15:25:07.500Z") + duration("1s") == timestamp("2024-03-08T15:25:08.500Z") && id == 23"#,
            &[23],
        ),
        (
            r#"timestamp("2024-03-08T15:25:09.500Z") - duration("1s") == timestamp("2024-03-08T15:25:08.500Z") && id == 23"#,
            &[23],
        ),
        // A duration of milliseconds (SQLite '+0.5 seconds') keeps the
        // fraction, and a sum on a whole second equals a whole-second literal
        // and a stored whole second.
        (
            r#"created_at == timestamp("2024-03-08T15:25:06.623Z") + duration("500ms")"#,
            &[23],
        ),
        (
            r#"timestamp("2024-03-08T15:25:07.500Z") + duration("500ms") == timestamp("2024-03-08T15:25:08Z") && id == 23"#,
            &[23],
        ),
        (
            r#"created_at == timestamp("2024-06-01T11:59:59.500Z") + duration("500ms") + duration("1h") - duration("1h") && id > 26"#,
            &[27, 28, 29],
        ),
    ] {
        check(cel, options.clone(), want);
    }
}

#[test]
fn arithmetic_by_a_duration_under_a_second_keeps_its_fraction() {
    // Outside a comparison, on SQLite datetime(x, '+0.1 seconds') added the
    // fraction and dropped it: getMilliseconds() of the sum was 0. A modifier
    // with a fraction now takes strftime('%Y-%m-%d %H:%M:%f', x, m).
    // updated_at is 08:00:07.1, .12, 07 and .123 on rows 1 to 4 and NULL
    // elsewhere; created_at is a whole second on every row but 23 (.123) and 26 (.2504).
    let options = people().schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("id", "int"),
            FieldSchema::new("created_at", "timestamp"),
            FieldSchema::new("updated_at", "timestamp"),
        ]),
    );
    for (cel, want) in [
        (
            r#"(updated_at + duration("100ms")).getMilliseconds() == 200"#,
            vec![1],
        ),
        (
            r#"(updated_at + duration("100ms")).getMilliseconds() == 100"#,
            vec![3],
        ),
        (
            r#"(updated_at - duration("-250ms") + duration("1h")).getMilliseconds() == 350"#,
            vec![1],
        ),
        (
            r#"(updated_at - duration("1500ms")).getSeconds() == 5"#,
            vec![1, 2, 3, 4],
        ),
        (
            r#"(created_at - duration("1500ms")).getMilliseconds() == 500"#,
            (1..=29).filter(|i| ![23, 26].contains(i)).collect(),
        ),
        (
            r#"(timestamp("2024-03-08T15:25:07Z") + duration("100ms")).getMilliseconds() == 100 && id == 1"#,
            vec![1],
        ),
    ] {
        check(cel, options.clone(), &want);
    }
}

#[test]
fn timestamp_of_a_string_keeps_its_fraction_in_a_comparison() {
    // On SQLite timestamp(x) of a string that is not a literal was
    // julianday(datetime(x)) in a comparison, and datetime() drops a fraction
    // of a second: these selected row 3 (updated_at 08:00:07) instead of row
    // 1 (08:00:07.1). It is now julianday(x[, m...]).
    let options = people().schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("id", "int"),
            FieldSchema::new("updated_at", "timestamp"),
        ]),
    );
    for cel in [
        r#"["2024-05-01T08:00:07.100Z"].exists(s, timestamp(s) == updated_at)"#,
        r#"["2024-05-01T08:00:07.050Z"].exists(s, timestamp(s) + duration("50ms") == updated_at)"#,
    ] {
        check(cel, options.clone(), &[1]);
    }
}

#[test]
fn integer_division_of_accessors_truncates() {
    // Every created_at is in 2021 to 2024; getMonth() is zero-based, so only
    // January (rows 1 and 2) gives 0 / 2. An accessor of more than one term
    // keeps its grouping: on SQLite `... - 1 / 2` would be the month itself.
    let all: Vec<i64> = (1..=29).collect();
    check("created_at.getFullYear() / 100 == 20", people(), &all);
    check(
        "created_at.getFullYear() / 1000 * 1000 == 2000",
        people(),
        &all,
    );
    check("created_at.getMonth() / 2 == 0", people(), &[1, 2]);
    check("12 / (created_at.getMonth() + 1) == 12", people(), &[1, 2]);
}

#[test]
fn integer_division_of_a_modulo_truncates() {
    // SQLite's MOD() is a REAL: (MOD(age, 4) + 1) / 2 would not truncate,
    // and would select only the ages whose remainder is 1. Row 29 has no age.
    check(
        "(age % 4 + 1) / 2 == 1",
        people(),
        &[1, 2, 3, 5, 6, 9, 10, 13, 14, 17, 18, 21, 22],
    );
    check("(7 % 4) / 2 == 1", people(), &(1..=29).collect::<Vec<_>>());
}
