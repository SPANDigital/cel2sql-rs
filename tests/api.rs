//! The public API, beyond what the conformance suite covers.

use cel2sql::{
    Dialect, Error, FieldSchema, Options, Schema, Value, convert, convert_parameterized,
};

#[test]
fn defaults_to_postgresql() {
    assert_eq!(
        convert("age >= 18", &Options::new()).unwrap(),
        convert("age >= 18", &Options::new().dialect(Dialect::PostgreSql)).unwrap()
    );
    assert_eq!(Dialect::from_name("postgresql"), Some(Dialect::PostgreSql));
    assert_eq!(Dialect::PostgreSql.name(), "postgresql");
    assert_eq!(Dialect::from_name("oracle"), None);
}

#[test]
fn parameters_are_bound_in_order() {
    let got = convert_parameterized(
        r#"name == "a" && age > 3 && height < 1.5 && data == b"x""#,
        &Options::new(),
    )
    .unwrap();
    assert_eq!(
        got.sql,
        "name = $1 AND age > $2 AND height < $3 AND data = $4"
    );
    assert_eq!(
        got.params,
        vec![
            Value::String("a".into()),
            Value::Int(3),
            Value::Double(1.5),
            Value::Bytes(b"x".to_vec()),
        ]
    );
}

#[test]
fn param_start_index_shifts_placeholders() {
    let options = Options::new().param_start_index(5);
    let got = convert_parameterized(r#"name == "a" && age > 3"#, &options).unwrap();
    assert_eq!(got.sql, "name = $5 AND age > $6");
    let clamped = convert_parameterized("age > 3", &Options::new().param_start_index(0)).unwrap();
    assert_eq!(clamped.sql, "age > $1");
}

#[test]
fn booleans_and_null_stay_inline() {
    let got = convert_parameterized("active == true && x == null", &Options::new()).unwrap();
    assert_eq!(got.sql, "active IS TRUE AND x IS NULL");
    assert!(got.params.is_empty());
}

#[test]
fn column_alias_renames_identifiers() {
    let options = Options::new().column_alias("name", "full_name");
    assert_eq!(
        convert(r#"name == "a""#, &options).unwrap(),
        "full_name = 'a'"
    );
}

#[test]
fn json_variables_read_keys() {
    let options = Options::new()
        .json_variable("page", Some("string"))
        .json_variable("counts", Some("int"));
    assert_eq!(
        convert(r#"page.title == "x""#, &options).unwrap(),
        "page->>'title' = 'x'"
    );
    assert_eq!(
        convert("counts.a > 1", &options).unwrap(),
        "(counts->>'a')::numeric > 1"
    );
    assert_eq!(
        convert("has(page.title)", &options).unwrap(),
        "page->'title' IS NOT NULL"
    );
}

#[test]
fn schemas_say_what_a_column_is() {
    let options = Options::new().schema(
        "t",
        Schema::new(vec![
            FieldSchema::new("tags", "text").repeated(),
            FieldSchema::new("doc", "jsonb").json(true),
            FieldSchema::new("flag", "bool"),
        ]),
    );
    assert_eq!(
        convert(r#""a" in t.tags"#, &options).unwrap(),
        "'a' = ANY(t.tags)"
    );
    assert_eq!(
        convert(r#"t.doc.k == "v""#, &options).unwrap(),
        "t.doc->>'k' = 'v'"
    );
    assert_eq!(
        convert("size(tags)", &options).unwrap(),
        "CARDINALITY(tags)"
    );
}

#[test]
fn validate_schema_refuses_unknown_fields() {
    let options = Options::new()
        .schema("t", Schema::new(vec![FieldSchema::new("a", "int")]))
        .validate_schema(true);
    assert_eq!(convert("t.a > 1", &options).unwrap(), "t.a > 1");
    let err = convert("t.b > 1", &options).unwrap_err();
    assert!(matches!(err, Error::InvalidSchema(_)), "{err}");
    let err = convert("a > 1", &Options::new().validate_schema(true)).unwrap_err();
    assert!(matches!(err, Error::InvalidSchema(_)), "{err}");
}

#[test]
fn limits_are_enforced() {
    let deep = format!("{}1{}", "(".repeat(5), ")".repeat(5));
    let nested = (0..20)
        .map(|i| format!("a{i} == 1"))
        .collect::<Vec<_>>()
        .join(" && ");
    assert!(convert(&deep, &Options::new()).is_ok());
    let err = convert(&nested, &Options::new().max_depth(3)).unwrap_err();
    assert_eq!(err.kind(), "limit-exceeded");
    let err = convert(&nested, &Options::new().max_output_length(20)).unwrap_err();
    assert_eq!(err.kind(), "limit-exceeded");
}

#[test]
fn errors_have_suite_kinds() {
    let kind = |cel: &str| convert(cel, &Options::new()).unwrap_err().kind();
    assert_eq!(kind("name =="), "parse-error");
    assert_eq!(kind(r#"name.indexOf("o", -1) == 1"#), "invalid-arguments");
    assert_eq!(kind(r#"name.matches("(a+)+")"#), "invalid-regex");
    assert_eq!(
        kind(r#"created_at + duration("1x") > now"#),
        "invalid-duration"
    );
    assert_eq!(
        kind(r#"name.split(" ", age) == []"#),
        "unsupported-expression"
    );
    assert_eq!(kind("select == 1"), "invalid-field-name");
}

#[test]
fn identifiers_are_validated() {
    assert!(convert("t.select == 1", &Options::new()).is_err());
    assert!(convert(r#"m["not a key"] == 1"#, &Options::new()).is_err());
}

/// SPEC.md, "Reserved words", "JSON keys": a key is data inside a quoted
/// path, so no reserved word and no column-name limit applies to it, except
/// on OpenSearch, which writes it bare.
#[test]
fn json_keys_meet_no_word_or_length_check() {
    let long = "k".repeat(100);
    for dialect in [Dialect::PostgreSql, Dialect::MySql, Dialect::Sqlite] {
        let options = Options::new()
            .dialect(dialect)
            .json_variable("page", Some("string"));
        for cel in [
            r#"page.update == "a""#.to_string(),
            r#"page["select"] == "a""#.to_string(),
            format!(r#"page.{long} == "a""#),
        ] {
            assert!(convert(&cel, &options).is_ok(), "{dialect:?}: {cel}");
        }
        assert!(convert(r#"page["not a key"] == "a""#, &options).is_err());
    }
    let os = Options::new()
        .dialect(Dialect::OpenSearch)
        .json_variable("page", Some("string"));
    assert!(matches!(
        convert(r#"page["select"] == "a""#, &os),
        Err(Error::InvalidFieldName(_))
    ));
}

/// A JSON column is written bare, `t.col`, so it is a column name: reserved
/// words and the dialect's column-name limit apply to it. Only the keys
/// inside the path are exempt.
#[test]
fn json_columns_are_column_names() {
    let json_column = |dialect: Dialect, column: &str| {
        Options::new().dialect(dialect).schema(
            "t",
            Schema::new(vec![FieldSchema::new(column, "jsonb").json(true)]),
        )
    };
    for dialect in [Dialect::Sqlite, Dialect::PostgreSql] {
        let options = json_column(dialect, "select");
        for cel in [
            r#"t.select.k == "v""#,
            r#"t.select["k"] == "v""#,
            "has(t.select.k)",
            "has(t.select.a.b)",
        ] {
            assert!(
                matches!(convert(cel, &options), Err(Error::InvalidFieldName(_))),
                "{dialect:?}: {cel}"
            );
        }
    }
    // Past the limit on PostgreSQL (63), MySQL (64) and BigQuery (300).
    for (dialect, at, at_sql) in [
        (Dialect::PostgreSql, 63, "t.{c}->>'k' = 'v'"),
        (Dialect::MySql, 64, "t.{c}->>'$.k' = 'v'"),
        (Dialect::BigQuery, 300, "JSON_VALUE(t.{c}, '$.k') = 'v'"),
    ] {
        let c = format!("c{}", "x".repeat(at - 1));
        assert_eq!(
            convert(&format!(r#"t.{c}.k == "v""#), &json_column(dialect, &c)).unwrap(),
            at_sql.replace("{c}", &c)
        );
        let past = format!("{c}x");
        for cel in [
            format!(r#"t.{past}.k == "v""#),
            format!("has(t.{past}.a.b)"),
        ] {
            assert!(
                matches!(
                    convert(&cel, &json_column(dialect, &past)),
                    Err(Error::InvalidFieldName(_))
                ),
                "{dialect:?}: {}",
                past.len()
            );
        }
    }
    // No limit on SQLite: a 301-character JSON column converts.
    let c = format!("c{}", "x".repeat(300));
    assert_eq!(
        convert(
            &format!(r#"t.{c}.k == "v""#),
            &json_column(Dialect::Sqlite, &c)
        )
        .unwrap(),
        format!("json_extract(t.{c}, '$.k') = 'v'")
    );
    // A reserved key under an ordinary JSON column converts, by field, by
    // index, nested and under has().
    let sqlite = json_column(Dialect::Sqlite, "doc");
    let pg = json_column(Dialect::PostgreSql, "doc");
    let mysql = json_column(Dialect::MySql, "doc");
    for (cel, options, sql) in [
        (
            r#"t.doc.update == "v""#,
            &sqlite,
            "json_extract(t.doc, '$.update') = 'v'",
        ),
        (
            r#"t.doc["select"] == "v""#,
            &sqlite,
            "json_extract(t.doc, '$.select') = 'v'",
        ),
        (r#"t.doc["select"] == "v""#, &pg, "t.doc->>'select' = 'v'"),
        (
            r#"t.doc.specs.lateral == "v""#,
            &pg,
            "t.doc->'specs'->>'lateral' = 'v'",
        ),
        (r#"t["doc"].select == "v""#, &pg, "t.doc->>'select' = 'v'"),
        (
            r#"t.doc["a"].update == "v""#,
            &mysql,
            "t.doc->>'$.a.update' = 'v'",
        ),
        ("has(t.doc.update)", &pg, "t.doc->'update' IS NOT NULL"),
        (
            "has(t.doc.a.select)",
            &sqlite,
            "json_type(t.doc, '$.a.select') IS NOT NULL",
        ),
    ] {
        assert_eq!(convert(cel, options).unwrap(), sql, "{cel}");
    }
}

/// A chain that does not start at the table, `t.rows[0]["a"]["b"]` (the
/// keys follow a numeric index), is not read as a JSON column: its first key
/// is no column of `t`, even with schema validation.
#[test]
fn index_chains_after_a_list_index_are_not_columns() {
    let cel = r#"t.rows[0]["a"]["b"] == 1"#;
    for validate in [false, true] {
        let on = |dialect: Dialect| {
            Options::new()
                .dialect(dialect)
                .validate_schema(validate)
                .schema(
                    "t",
                    Schema::new(vec![
                        FieldSchema::new("rows", "record")
                            .repeated()
                            .with_schema(vec![
                                FieldSchema::new("a", "record")
                                    .with_schema(vec![FieldSchema::new("b", "int64")]),
                            ]),
                    ]),
                )
        };
        for (dialect, sql) in [
            (Dialect::Spark, "get(t.rows, 0).a.b = 1"),
            (Dialect::PostgreSql, "t.rows[1].a.b = 1"),
            (Dialect::DuckDb, "t.rows[1].a.b = 1"),
            (Dialect::Sqlite, "json_extract(t.rows, '$[0]').a.b = 1"),
        ] {
            assert_eq!(
                convert(cel, &on(dialect)).unwrap(),
                sql,
                "{dialect:?} {validate}"
            );
        }
    }
}

/// A list index between keys is a step of the JSON path, and counts one
/// level toward the depth limit (SPEC.md, "Limits", "Steps of a chain"):
/// long chains after an index, by field, by index and from a loop element,
/// fail fast with `limit-exceeded`.
#[test]
fn long_chains_after_a_list_index_fail_fast() {
    let opts = Options::new().json_variable("tree", None);
    for n in [200, 10_000] {
        let fields = format!("tree.rows[0]{} == \"x\"", ".a".repeat(n));
        let indexes = format!("tree[\"rows\"][0]{} == \"x\"", "[\"a\"]".repeat(n));
        let element = format!("tree.rows.exists(r, r{} == \"x\")", "[\"a\"]".repeat(n));
        let has = format!("has(tree.rows[0]{})", ".a".repeat(n));
        for cel in [fields, indexes, element, has] {
            let start = std::time::Instant::now();
            let err = convert(&cel, &opts).unwrap_err();
            assert_eq!(err.kind(), "limit-exceeded", "{n}");
            assert!(start.elapsed() < std::time::Duration::from_secs(2), "{n}");
        }
    }
}

/// An iteration variable over a list that is not held in JSON is no JSON
/// value, even with the name of a JSON variable: its string indexes keep
/// their form (SPEC.md, "JSON key chains", "Chains on loop elements").
#[test]
fn loop_elements_outside_json_keep_their_form() {
    let opts = Options::new().json_variable("tree", None);
    for (cel, sql) in [
        (
            r#"[{"a": {"b": 1}}].exists(tree, tree["a"]["b"] == 1)"#,
            "EXISTS (SELECT 1 FROM UNNEST(ARRAY[ROW(ROW(1))]) AS tree WHERE tree.a.b = 1)",
        ),
        (
            r#"["a"].exists(tree, tree == "a")"#,
            "EXISTS (SELECT 1 FROM UNNEST(ARRAY['a']) AS tree WHERE tree = 'a')",
        ),
        (
            r#"tree.rows.exists(r, r["a"]["b"] == "x")"#,
            "EXISTS (SELECT 1 FROM jsonb_array_elements(tree->'rows') AS r(r) WHERE r->'a'->>'b' = 'x')",
        ),
    ] {
        assert_eq!(convert(cel, &opts).unwrap(), sql, "{cel}");
    }
}

/// `has()` away from the top is guarded wherever it stands, not only under
/// `NOT` (SPEC.md, "JSON key chains", "`has()` where CEL fails").
#[test]
fn has_away_from_the_top_is_guarded() {
    let opts = Options::new().json_variable("tree", None);
    assert_eq!(
        convert("has(tree.a.b) == false", &opts).unwrap(),
        "CASE WHEN jsonb_typeof(tree->'a') = 'object' THEN jsonb_extract_path(tree, 'a', 'b') IS NOT NULL END IS FALSE"
    );
    assert_eq!(
        convert("has(tree.a.b) || has(tree.c)", &opts).unwrap(),
        "jsonb_extract_path(tree, 'a', 'b') IS NOT NULL OR tree->'c' IS NOT NULL"
    );
}

/// SPEC.md, "Limits", "Column names": one limit per dialect.
#[test]
fn column_names_meet_the_dialect_limit() {
    let name = |n: usize| format!("c{}", "x".repeat(n - 1));
    for (dialect, limit) in [
        (Dialect::PostgreSql, Some(63)),
        (Dialect::MySql, Some(64)),
        (Dialect::BigQuery, Some(300)),
        (Dialect::OpenSearch, Some(50_000)),
        (Dialect::Sqlite, None),
        (Dialect::DuckDb, None),
        (Dialect::Spark, None),
    ] {
        let options = Options::new().dialect(dialect).max_output_length(1_000_000);
        let at = limit.unwrap_or(60_000);
        assert!(
            convert(&format!("{} == 1", name(at)), &options).is_ok(),
            "{dialect:?} at {at}"
        );
        let past = convert(&format!("{} == 1", name(at + 1)), &options);
        if limit.is_some() {
            assert!(
                matches!(past, Err(Error::InvalidFieldName(_))),
                "{dialect:?} past {at}"
            );
        } else {
            assert!(past.is_ok(), "{dialect:?} past {at}");
        }
    }
}

#[test]
fn odd_input_fails_cleanly_or_converts() {
    let options = Options::new().json_variable("j", None).schema(
        "t",
        Schema::new(vec![FieldSchema::new("doc", "jsonb").json(true)]),
    );
    for cel in [
        "[1, 2].map(x, x * 2)",
        r#"{"a": 1}.a == 1"#,
        "x.y.z()",
        "has(a.b.c)",
        "has(j.a.b)",
        "has(t.doc.a)",
        "a[b][c] == 1",
        "-(-x) == 1",
        "!(!x)",
        "1u + 2u == 3u",
        r#"b"abc" + b"d" == b"abcd""#,
        r#""a".format([])"#,
        r#"timestamp("x", "y").getHours("z") == 1"#,
        r#"duration("1h") > duration("2h")"#,
        "[].all(x, x)",
        r#"x in {"a": 1}"#,
        "size()",
        "int()",
        "Msg{a: 1}",
        "j.a.b.c == j.d",
        r#"t.doc.a.exists(e, e.f == 1 && e["g"] == "h")"#,
        "x.exists(y, y.exists(z, z == y))",
        "(a + b).c == 1",
        "x ? y : z",
        "1.0 / 0.0 == x",
        "x.filter(y, y > 1).map(z, z + 1).exists(w, w == 2)",
        "!(x in [1, 2]) && !(a || !b)",
        "!(t.doc.a in [])",
        r#"!x.exists(e, e == "a") || !t.doc.l.exists(e, e.k > 1)"#,
        r#"[1, 2].exists(e, e == x && [3].exists(f, f == e))"#,
        r#"!(name.startsWith(p) && name.matches(q))"#,
        "!(x == null) ? !y : !(z < 1)",
    ] {
        for &dialect in Dialect::ALL {
            let options = options.clone().dialect(dialect);
            let _ = convert(cel, &options);
            let _ = convert_parameterized(cel, &options);
        }
    }
}

#[test]
fn every_dialect_has_a_suite_name() {
    let names: Vec<&str> = Dialect::ALL.iter().map(|d| d.name()).collect();
    assert_eq!(
        names,
        [
            "postgresql",
            "mysql",
            "sqlite",
            "duckdb",
            "bigquery",
            "spark",
            "opensearch"
        ]
    );
    for &dialect in Dialect::ALL {
        assert_eq!(Dialect::from_name(dialect.name()), Some(dialect));
    }
}

#[test]
fn opensearch_pushes_not_down() {
    let options = Options::new().dialect(Dialect::OpenSearch);
    assert_eq!(
        convert(r#"!(age < 18 || name == "x")"#, &options).unwrap(),
        "age >= 18 AND NOT name = 'x'"
    );
    assert_eq!(
        convert("!(age in [1, 2])", &options).unwrap(),
        "NOT age = 1 AND NOT age = 2"
    );
    assert_eq!(
        convert(r#"tags.exists(t, t == "a")"#, &options).unwrap(),
        "tags = 'a'"
    );
    assert_eq!(
        convert("[1, 2].exists(v, age == v)", &options).unwrap(),
        "(age = 1 OR age = 2)"
    );
    assert!(matches!(
        convert("!(age in [])", &options),
        Ok(s) if s == "1 = 1"
    ));
}

fn on(dialect: Dialect) -> Options {
    Options::new().dialect(dialect).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("tags", "text").repeated(),
        ]),
    )
}

#[test]
fn mysql_double_casts_keep_the_fraction() {
    // Unqualified DECIMAL is DECIMAL(10, 0): CAST('1.5' AS DECIMAL) is 2.
    assert_eq!(
        convert(r#"double("1.5") == 1.5"#, &on(Dialect::MySql)).unwrap(),
        "CAST('1.5' AS DOUBLE) = 1.5"
    );
}

#[test]
fn mysql_refuses_join() {
    // JSON_UNQUOTE(tags) was the JSON text of the list, delimiter ignored.
    for cel in [r#"tags.join(",") == "a,b""#, r#"tags.join() == "ab""#] {
        let err = convert(cel, &on(Dialect::MySql)).unwrap_err();
        assert!(matches!(err, Error::UnsupportedDialectFeature(_)), "{err}");
    }
}

#[test]
fn spark_split_delimiters_are_literal() {
    // Spark's split takes a regular expression; CEL's delimiter is a string.
    let spark = on(Dialect::Spark);
    assert_eq!(
        convert(r#"name.split(".").size() == 2"#, &spark).unwrap(),
        r"array_size(split(name, '\\.')) = 2"
    );
    assert_eq!(
        convert(r#"name.split("a|b", 2)[0] == "x""#, &spark).unwrap(),
        r"get(split(name, 'a\\|b', 2), 0) = 'x'"
    );
    let bound = convert_parameterized(r#"name.split("$(x)").size() == 2"#, &spark).unwrap();
    assert_eq!(bound.sql, "array_size(split(name, ?)) = ?");
    assert_eq!(bound.params[0], Value::String(r"\$\(x\)".into()));
    // A delimiter that is not a literal cannot be escaped.
    let err = convert("name.split(name).size() == 2", &spark).unwrap_err();
    assert!(matches!(err, Error::UnsupportedDialectFeature(_)), "{err}");
    // A plain delimiter is written as it is.
    assert_eq!(
        convert(r#"name.split(" ").size() == 3"#, &spark).unwrap(),
        "array_size(split(name, ' ')) = 3"
    );
}

#[test]
fn spark_comprehensions_are_higher_order_functions() {
    let spark = Options::new().dialect(Dialect::Spark).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("tags", "text").repeated(),
        ]),
    );
    let cases = [
        // map() with a filter filters first.
        (
            r#"tags.map(t, t != "a", t + "!").exists(y, y == "b!")"#,
            "exists(transform(filter(tags, t -> NOT (t <=> 'a')), t -> concat(t, '!')), y -> y = 'b!')",
        ),
        // size() of map()/filter() has no COALESCE: NULL for a NULL list.
        (
            r#"size(tags.map(t, t + "!")) == 2"#,
            "array_size(transform(tags, t -> concat(t, '!'))) = 2",
        ),
        (
            r#"tags.filter(t, t == "a").size() == 1"#,
            "array_size(filter(tags, t -> t = 'a')) = 1",
        ),
        // exists() and forall() take no list guard; away from the top the
        // predicate of exists() is null-safe.
        (
            r#"!tags.exists(t, t == "a") && tags.all(t, t != "b")"#,
            "NOT exists(tags, t -> t <=> 'a') AND forall(tags, t -> NOT (t <=> 'b'))",
        ),
        // exists_one() takes no list guard: array_size() of a NULL array is
        // NULL (size() would be -1 without ANSI mode).
        (
            r#"!tags.exists_one(t, t == "a")"#,
            "NOT (array_size(filter(tags, t -> t = 'a')) = 1)",
        ),
        // Away from the top, an element compared with any expression is
        // null-safe; at the top it is not.
        (
            r#"!tags.exists(t, t == name + "!")"#,
            "NOT exists(tags, t -> CASE WHEN concat(name, '!') IS NOT NULL THEN t <=> concat(name, '!') END)",
        ),
        (
            r#"tags.exists(t, t == name + "!")"#,
            "exists(tags, t -> t = concat(name, '!'))",
        ),
        // A lambda sees the variables of the lambdas around it.
        (
            r#"tags.exists(a, tags.all(b, a == b))"#,
            "exists(tags, a -> forall(tags, b -> a <=> b))",
        ),
    ];
    for (cel, want) in cases {
        assert_eq!(convert(cel, &spark).unwrap(), want, "{cel}");
    }
}

#[test]
fn sqlite_timestamp_literals_keep_milliseconds() {
    let sqlite = on(Dialect::Sqlite);
    assert_eq!(
        convert(
            r#"timestamp("2024-01-01T10:00:00.500Z").getMilliseconds() == 500"#,
            &sqlite
        )
        .unwrap(),
        "CAST(substr(strftime('%f', strftime('%Y-%m-%d %H:%M:%f', '2024-01-01T10:00:00.500Z')), 4) AS INTEGER) = 500"
    );
    // Outside a comparison a whole second keeps datetime(); so does a
    // fraction of zeros. In a comparison the literal is written as it is.
    for text in ["2024-01-01T10:00:00Z", "2024-01-01T10:00:00.000Z"] {
        assert_eq!(
            convert(&format!(r#"timestamp("{text}").getHours() == 10"#), &sqlite).unwrap(),
            format!("CAST(strftime('%H', datetime('{text}')) AS INTEGER) = 10")
        );
        assert_eq!(
            convert(
                &format!(r#"timestamp("{text}") < timestamp("{text}")"#),
                &sqlite
            )
            .unwrap(),
            format!("julianday('{text}') < julianday('{text}')")
        );
    }
    // SQLite keeps milliseconds only, in a comparison or not.
    for cel in [
        r#"timestamp("2024-01-01T10:00:00.0005Z") == x"#,
        r#"timestamp("2024-01-01T10:00:00.0005Z").getHours() == 10"#,
    ] {
        let err = convert(cel, &sqlite).unwrap_err();
        assert!(matches!(err, Error::UnsupportedDialectFeature(_)), "{err}");
    }
}

#[test]
fn sqlite_compares_timestamps_by_julian_day() {
    let sqlite = Options::new().dialect(Dialect::Sqlite).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("age", "int"),
            FieldSchema::new("created_at", "timestamp"),
            FieldSchema::new("updated_at", "timestamp"),
        ]),
    );
    let cases: &[(&str, &str)] = &[
        // Every duration and interval added or subtracted is a modifier.
        (
            r#"created_at < timestamp("2024-01-01T00:19:59.600Z") - duration("1h") - duration("-1h")"#,
            "julianday(created_at) < julianday('2024-01-01T00:19:59.600Z', '-1 hours', '+1 hours')",
        ),
        (
            r#"created_at + interval(1, DAY) >= timestamp("2024-01-01T00:20:00Z")"#,
            "julianday(created_at, '+'||1||' days') >= julianday('2024-01-01T00:20:00Z')",
        ),
        (
            r#"duration("1s") + created_at > timestamp("2024-01-01T00:20:00Z") - interval(age, SECOND)"#,
            "julianday(created_at, '+1 seconds') > julianday('2024-01-01T00:20:00Z', -(age)||' seconds')",
        ),
        // timestamp(x) of a string that is not a literal is julianday(x):
        // julianday(datetime(x)) would drop a fraction of a second.
        (
            r#"timestamp(name) + duration("1s") > created_at"#,
            "julianday(name, '+1 seconds') > julianday(created_at)",
        ),
        (
            r#"created_at == timestamp(name)"#,
            "julianday(created_at) = julianday(name)",
        ),
        (
            r#"timestamp(name) - duration("1h") + duration("50ms") < updated_at"#,
            "julianday(name, '-1 hours', '+0.05 seconds') < julianday(updated_at)",
        ),
        // Outside a comparison it keeps datetime(x).
        (
            r#"timestamp(name).getHours() == 8"#,
            "CAST(strftime('%H', datetime(name)) AS INTEGER) = 8",
        ),
        // Under a negation the operands stay julianday().
        (
            r#"!(updated_at <= created_at)"#,
            "NOT (julianday(updated_at) <= julianday(created_at))",
        ),
        // A comparison with null is not one of two timestamps.
        ("created_at == null", "created_at IS NULL"),
    ];
    for (cel, want) in cases {
        assert_eq!(&convert(cel, &sqlite).unwrap(), want, "{cel}");
    }
    // A timestamp minus a timestamp is a duration, which SQLite has no value
    // for (SPEC.md, "Durations outside timestamp arithmetic").
    let err = convert(r#"created_at - updated_at > duration("1h")"#, &sqlite).unwrap_err();
    assert!(matches!(err, Error::UnsupportedDialectFeature(_)), "{err}");
    let bound = convert_parameterized(
        r#"timestamp("2024-03-08T15:25:07.500Z") + duration("1s") == timestamp("2024-03-08T15:25:08.500Z")"#,
        &sqlite,
    )
    .unwrap();
    assert_eq!(bound.sql, "julianday(?, '+1 seconds') = julianday(?)");
    assert_eq!(
        bound.params,
        vec![
            Value::String("2024-03-08T15:25:07.500Z".into()),
            Value::String("2024-03-08T15:25:08.500Z".into()),
        ]
    );
    let bound = convert_parameterized(
        r#"timestamp(name) == timestamp("2024-05-01T08:00:07.100Z")"#,
        &sqlite,
    )
    .unwrap();
    assert_eq!(bound.sql, "julianday(name) = julianday(?)");
    assert_eq!(
        bound.params,
        vec![Value::String("2024-05-01T08:00:07.100Z".into())]
    );
}

#[test]
fn sqlite_julian_day_operands_step_through_identity_casts() {
    let schema = Schema::new(vec![
        FieldSchema::new("name", "text"),
        FieldSchema::new("created_at", "timestamp"),
        FieldSchema::new("updated_at", "timestamp"),
        FieldSchema::new("doc", "jsonb").json(true),
    ]);
    let sqlite = Options::new()
        .dialect(Dialect::Sqlite)
        .schema("people", schema.clone());
    let cases: &[(&str, &str)] = &[
        // timestamp(ts) of a timestamp, around or between moves, is stepped
        // through: julianday(datetime(created_at, '+1 seconds')) dropped
        // the fraction.
        (
            r#"timestamp(created_at + duration("1s")) == timestamp("2024-01-01T00:20:01.100Z")"#,
            "julianday(created_at, '+1 seconds') = julianday('2024-01-01T00:20:01.100Z')",
        ),
        (
            r#"timestamp(timestamp(created_at - duration("1h")) + duration("2h")) - duration("1s") > created_at"#,
            "julianday(created_at, '-1 hours', '+2 hours', '-1 seconds') > julianday(created_at)",
        ),
        // timestamp(x) of a dyn value is julianday(x).
        (
            r#"timestamp(people.doc.at) < created_at"#,
            "julianday(json_extract(people.doc, '$.at')) < julianday(created_at)",
        ),
    ];
    for (cel, want) in cases {
        assert_eq!(&convert(cel, &sqlite).unwrap(), want, "{cel}");
    }
    // Each node counts toward the depth limit once, and each identity cast
    // or move stepped through one level, as on PostgreSQL. The cel crate's
    // parser needs more than a test thread's stack for twenty nested calls
    // in a debug build.
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || depth_counts_each_node_once(&schema))
        .unwrap()
        .join()
        .unwrap();
}

fn depth_counts_each_node_once(schema: &Schema) {
    let nested = (0..20).fold("created_at".to_string(), |x, _| format!("timestamp({x})"));
    for dialect in [Dialect::Sqlite, Dialect::PostgreSql] {
        let at = |cel: &str, depth: usize| {
            let options = Options::new()
                .dialect(dialect)
                .schema("people", schema.clone())
                .max_depth(depth);
            convert(cel, &options).and(convert_parameterized(cel, &options).map(|c| c.sql))
        };
        assert!(at("created_at == updated_at", 2).is_ok(), "{dialect:?}");
        assert!(at("created_at == updated_at", 1).is_err(), "{dialect:?}");
        let moved = r#"created_at + duration("1s") == updated_at"#;
        assert!(at(moved, 3).is_ok(), "{dialect:?}");
        assert!(at(moved, 2).is_err(), "{dialect:?}");
        let cel = format!("{nested} == updated_at");
        let err = at(&cel, 10).unwrap_err();
        assert_eq!(err.kind(), "limit-exceeded", "{dialect:?}");
        assert!(at(&cel, 22).is_ok(), "{dialect:?}");
    }
}

#[test]
fn durations_finer_than_a_dialect_keeps_are_refused() {
    for &dialect in Dialect::ALL {
        let options = Options::new().dialect(dialect);
        for cel in [
            r#"created_at + duration("1ns") > created_at"#,
            r#"created_at + duration("1500ns") > created_at"#,
        ] {
            let err = convert(cel, &options).unwrap_err();
            assert_eq!(
                err.kind(),
                "unsupported-dialect-feature",
                "{dialect:?} {cel}"
            );
        }
        let micro = convert(r#"created_at + duration("1500us") > created_at"#, &options);
        assert_eq!(micro.is_err(), dialect == Dialect::Sqlite, "{dialect:?}");
        assert!(
            convert(r#"created_at + duration("1500ms") > created_at"#, &options).is_ok(),
            "{dialect:?}"
        );
    }
}

#[test]
fn timestamp_of_a_timestamp_is_the_timestamp() {
    for &dialect in Dialect::ALL {
        let options = Options::new().dialect(dialect).schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("created_at", "timestamp"),
                FieldSchema::new("updated_at", "timestamp"),
            ]),
        );
        let sql = convert("timestamp(updated_at) == created_at", &options).unwrap();
        let want = if dialect == Dialect::Sqlite {
            "julianday(updated_at) = julianday(created_at)"
        } else {
            "updated_at = created_at"
        };
        assert_eq!(sql, want, "{dialect:?}");
    }
}

#[test]
fn sqlite_arithmetic_outside_a_comparison_keeps_its_fraction() {
    const F: &str = "'%Y-%m-%d %H:%M:%f'";
    let sqlite = Options::new().dialect(Dialect::Sqlite).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("age", "int"),
            FieldSchema::new("created_at", "timestamp"),
        ]),
    );
    // The operand of an accessor; `ms(x)` is getMilliseconds() of x.
    let ms = |x: &str| format!("CAST(substr(strftime('%f', {x}), 4) AS INTEGER) = 0");
    let cases: &[(&str, String)] = &[
        // datetime() would drop the fraction of the literal.
        (
            r#"(timestamp("2024-03-08T15:25:07.500Z") + duration("1s")).getMilliseconds() == 0"#,
            ms(&format!(
                "strftime({F}, strftime({F}, '2024-03-08T15:25:07.500Z'), '+1 seconds')"
            )),
        ),
        (
            r#"(timestamp("2023-12-31T00:20:00.600Z") - interval(1, DAY)).getMilliseconds() == 0"#,
            ms(&format!(
                "strftime({F}, strftime({F}, '2023-12-31T00:20:00.600Z'), '-'||1||' days')"
            )),
        ),
        // Any modifier, whatever the timestamp: one strftime() per move.
        (
            r#"(timestamp("2024-03-08T15:25:07.500Z") + duration("500ms")).getMilliseconds() == 0"#,
            ms(&format!(
                "strftime({F}, strftime({F}, '2024-03-08T15:25:07.500Z'), '+0.5 seconds')"
            )),
        ),
        (
            r#"(timestamp("2024-03-08T15:25:07.500Z") - interval(age, SECOND)).getMilliseconds() == 0"#,
            ms(&format!(
                "strftime({F}, strftime({F}, '2024-03-08T15:25:07.500Z'), -(age)||' seconds')"
            )),
        ),
        (
            r#"(created_at - duration("1500ms")).getMilliseconds() == 0"#,
            ms(&format!("strftime({F}, created_at, '-1.5 seconds')")),
        ),
        (
            r#"(created_at - duration("-250ms") + duration("1h")).getMilliseconds() == 0"#,
            ms(&format!(
                "strftime({F}, strftime({F}, created_at, '+0.25 seconds'), '+1 hours')"
            )),
        ),
        (
            r#"(timestamp("2024-01-01T00:20:00Z") + duration("2ms")).getMilliseconds() == 0"#,
            ms(&format!(
                "strftime({F}, datetime('2024-01-01T00:20:00Z'), '+0.002 seconds')"
            )),
        ),
        // Whole units too: datetime(x, m) would drop the fraction x holds.
        (
            r#"(created_at + duration("1h")).getMilliseconds() == 0"#,
            ms(&format!("strftime({F}, created_at, '+1 hours')")),
        ),
        (
            r#"(timestamp(name) + interval(age, SECOND)).getMilliseconds() == 0"#,
            ms(&format!("strftime({F}, datetime(name), (age)||' seconds')")),
        ),
        // timestamp(x) of a timestamp is x alone.
        (
            r#"timestamp(created_at + duration("1h")).getMilliseconds() == 0"#,
            ms(&format!("(strftime({F}, created_at, '+1 hours'))")),
        ),
    ];
    for (cel, want) in cases {
        assert_eq!(&convert(cel, &sqlite).unwrap(), want, "{cel}");
    }
    // SQLite computes to the millisecond: a duration finer than that is
    // refused, in a comparison or outside one.
    for cel in [
        r#"(created_at + duration("2us")).getMilliseconds() == 0"#,
        r#"created_at + duration("1500us") > created_at"#,
    ] {
        let err = convert(cel, &sqlite).unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedDialectFeature(_)),
            "{cel}: {err}"
        );
    }
}

#[test]
fn sqlite_computed_list_indexes_are_parenthesized() {
    // || binds more tightly than + on SQLite.
    assert_eq!(
        convert("[10, 20, 30][i + 1] == 20", &on(Dialect::Sqlite)).unwrap(),
        "json_extract(json_array(10, 20, 30), '$[' || (i + 1) || ']') = 20"
    );
}

#[test]
fn regex_patterns_pass_through_but_postgresql_class_escapes() {
    // Group openings are never rewritten; [(?:] matches (, ? or :.
    for (dialect, want) in [
        (Dialect::MySql, r"name REGEXP '[(?:]x(?:y)'"),
        (Dialect::DuckDb, "regexp_matches(name, '[(?:]x(?:y)')"),
        (Dialect::BigQuery, "REGEXP_CONTAINS(name, '[(?:]x(?:y)')"),
        (Dialect::PostgreSql, "name ~ '[(?:]x(?:y)'"),
    ] {
        assert_eq!(
            convert(r#"name.matches("[(?:]x(?:y)")"#, &on(dialect)).unwrap(),
            want,
            "{dialect:?}"
        );
    }
    assert_eq!(
        convert(r#"name.matches("^\\(?:$")"#, &on(Dialect::MySql)).unwrap(),
        r"name REGEXP '^\\(?:$'"
    );
    // PostgreSQL: \B is \Y, and a class escape in a bracket expression is
    // left to the engine.
    assert_eq!(
        convert(r#"name.matches("a\\B[\\d-]\\d")"#, &on(Dialect::PostgreSql)).unwrap(),
        r"name ~ 'a\Y[\d-][[:digit:]]'"
    );
}

/// The dialects that convert `matches()`.
const REGEX_DIALECTS: [Dialect; 6] = [
    Dialect::PostgreSql,
    Dialect::MySql,
    Dialect::DuckDb,
    Dialect::BigQuery,
    Dialect::Spark,
    Dialect::OpenSearch,
];

#[test]
fn the_regex_guard_reads_a_bracket_expression_as_one_character() {
    // Each of these repeats a group that holds a quantifier, or an
    // alternation: a ( ) | or quantifier inside [...] is a member of the set,
    // not syntax, and read as syntax the ) of ([)*a]+)+b closed its group.
    let refused = [
        r"([)*a]+)+b",
        r"(?:[)*a]+)+b",
        r"([^)]+)+b",
        r"([]a)]+)+b",
        r"([^])a]+)+b",
        r"([[:alpha:])]+)+b",
        r"([\])a]+)+b",
        // Quantified alternations.
        r"(a|[)a])*b",
        r"(a|a)*b",
        // A quantifier that is not right before the ) of the group.
        r"(a+a)+b",
        r"(a*b)*c",
        r"(?:a+b)+",
        r"(a{2}b)+",
    ];
    let accepted = [
        r"([+])+",    // a + in a bracket expression is a member
        r"\++",       // one or more literal +
        r"[(?=]x",    // a set of (, ? and =, not a lookahead
        r"[(?:]",     // a set of (, ? and :, not a group
        r"[(?P<]x",   // not a named group
        r"(\+a)+",    // an escaped + is no quantifier
        r"(\p{L})+",  // the braces of an escape are no quantifier
        r"(\x{41})+", // nor are these
        r"(a|b)?c",   // an optional alternation does not repeat
        r"(abc)+",
        r"a+b+c+",
    ];
    for dialect in REGEX_DIALECTS {
        for pattern in refused {
            let err = convert(&format!(r#"name.matches(r"{pattern}")"#), &on(dialect)).unwrap_err();
            assert!(
                matches!(err, Error::InvalidRegex(_)),
                "{dialect:?} {pattern}: {err}"
            );
        }
        for pattern in accepted {
            let got = convert(&format!(r#"name.matches(r"{pattern}")"#), &on(dialect));
            assert!(got.is_ok(), "{dialect:?} {pattern}: {got:?}");
        }
    }
}

#[test]
fn a_quantified_alternation_in_nested_groups_is_refused() {
    // A group that holds an alternation, at its own level or in a group
    // nested in it, and repeats without bound (*, +, {n,}, {n,m}). The check
    // saw a | only in a group with no ) between it and the quantified ).
    let refused = [
        r"(a|(aa))+b",
        r"((aa)|a)+b",
        r"(x(a|aa))+b",
        r"(a|(?:aa))+b",
        r"(?:a|(?:aa))*b",
        r"(?:(?:aa)|a)+b",
        r"(a|(?:aa)){1,}b",
        r"(a|aa){2,}b",
        r"(a|aa){2,5}b",
        r"(a|a)*b",
    ];
    let accepted = [
        r"(?:ab)+",
        r"(abc)+",
        r"a+b+c+",
        r"(a|b){3}",  // a bounded repetition of an alternation
        r"(a|b)?",    // an optional alternation
        r"(?:a|b)c+", // an alternation that does not repeat
        r"a|b+",      // a | outside every group
        r"((a)(b))+", // nested groups without an alternation
        r"([|]a)+",   // a | in a bracket expression
        r"(\|a)+",    // an escaped |
    ];
    for dialect in REGEX_DIALECTS {
        for pattern in refused {
            let err = convert(&format!(r#"name.matches(r"{pattern}")"#), &on(dialect)).unwrap_err();
            assert!(
                matches!(&err, Error::InvalidRegex(m) if m.contains("quantified alternation")),
                "{dialect:?} {pattern}: {err}"
            );
        }
        for pattern in accepted {
            let got = convert(&format!(r#"name.matches(r"{pattern}")"#), &on(dialect));
            assert!(got.is_ok(), "{dialect:?} {pattern}: {got:?}");
        }
    }
}

/// Whether `pattern` converts on `dialect`, or is refused as an invalid regex.
fn regex_accepted(dialect: Dialect, pattern: &str) -> bool {
    match convert(&format!(r#"name.matches(r"{pattern}")"#), &on(dialect)) {
        Ok(_) => true,
        Err(Error::InvalidRegex(_)) => false,
        Err(err) => panic!("{dialect:?} {pattern}: {err}"),
    }
}

#[test]
fn an_inline_flag_group_only_at_the_start_and_no_extended_mode() {
    // After an atom RE2 attaches a following quantifier to the atom, so
    // (a+)(?i)+b is (a+)+b; PostgreSQL, MySQL and Java reject the pattern.
    // Extended mode makes Java and PostgreSQL ignore the space in {1, },
    // which RE2 reads as literal text.
    let refused = [
        r"abc(?i)",
        r"(a+)(?i)+b",
        r"(a|aa)(?i)+b",
        r"a(?U)b",
        r"(?x)abc",
        r"(?x)(a+){1, }b",
        r"(?ix)abc",
        r"(?x:a b)",
        // White space in a flag group: Java skips it once x is on, so
        // (?x )(a+) +b is (a+)+b on Spark and OpenSearch.
        r"(?x )(a+) +b",
        r"(?x :(a+) +b)",
        r"(?ix)a",
        r"(? i)a",
        r"(?i x)a",
        // Quoted text: read as one character, an empty quote hid the
        // quantifier on the group before it, so (a+)\Q\E+b is (a+)+b.
        r"(a+)\Q\E+b",
        r"(a|aa)\Q\E+b",
        r"a\Qb\Ec",
        r"\Q[\E(a+)+]",
    ];
    for dialect in REGEX_DIALECTS {
        for pattern in refused {
            assert!(!regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
        for pattern in [r"(?i)abc", r"(?:ab)+"] {
            assert!(regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
    }
}

#[test]
fn a_brace_that_opens_no_count_is_refused_where_the_engine_rejects_it() {
    use Dialect::{BigQuery, DuckDb, MySql, OpenSearch, PostgreSql, Spark};
    // A count with a leading zero or a space: RE2 reads it as literal text,
    // the others as a count or an error. Refused on every dialect.
    for dialect in REGEX_DIALECTS {
        for pattern in [r"(a|b){01,2}", r"a{01}", r"a{1, }", r"a{ 1}"] {
            assert!(!regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
        for pattern in [r"a{3}", r"a{0,10}", r"(a|b){3}", r"a\{x}"] {
            assert!(regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
    }
    // Literal text in RE2 (DuckDB, BigQuery) and, before a non-digit, in
    // PostgreSQL; "Illegal repetition" in Java (Spark, OpenSearch) and an
    // error in ICU (MySQL).
    for pattern in [
        r"(a{x}b)+",
        r"(a+){x}",
        r"(a|b){red,blue}",
        r"(a|b){,3}x",
        r"a{",
    ] {
        for dialect in [PostgreSql, DuckDb, BigQuery] {
            assert!(regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
        for dialect in [MySql, Spark, OpenSearch] {
            assert!(!regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
    }
    // A { before a digit opens a bound in PostgreSQL, which must be well formed.
    for pattern in [r"(a|b){2,x}", r"a{2", r"a{1,2,3}"] {
        for dialect in [DuckDb, BigQuery] {
            assert!(regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
        for dialect in [PostgreSql, MySql, Spark, OpenSearch] {
            assert!(!regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
    }
}

#[test]
fn a_pattern_that_does_not_compile_as_re2_is_refused_everywhere() {
    // Rule 9 (Go's regexp/syntax, ported in src/re2.rs), and rule 6 for a
    // backreference: \12 is an octal escape in RE2 and a backreference in
    // PostgreSQL, ICU and Java.
    for dialect in REGEX_DIALECTS {
        for pattern in [
            r"(a)\1",
            r"\12",
            r"[\1]",
            r"([a[b]c)]+)+b",
            r"(a",
            r"a++",
            r"(?>a)",
            r"a{1001}",
            r"\p{Foo}",
            r"[z-a]",
            r"\Z",
        ] {
            assert!(!regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
        for pattern in [
            r"\\1",
            r"[\\1]",
            r"a{2}b",
            r"^[\[(]",
            r"a&&b",
            r"\p{Greek}+",
        ] {
            assert!(regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
    }
}

#[test]
fn a_bracket_in_a_bracket_expression_is_refused_where_it_nests() {
    use Dialect::{BigQuery, DuckDb, MySql, OpenSearch, PostgreSql, Spark};
    // Rule 8: ICU (MySQL) and Java (Spark, OpenSearch) read [ in a set as a
    // nested class and && as an intersection; RE2 and PostgreSQL's ARE read
    // members.
    for pattern in [
        r"^[[(]",
        r"[[:alpha:]]",
        r"[a&&b]",
        r"[^a[]",
        r"[]a[]",
        r"[a\]&&b]",
    ] {
        for dialect in [MySql, Spark, OpenSearch] {
            assert!(!regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
        for dialect in [PostgreSql, DuckDb, BigQuery] {
            assert!(regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
    }
    for pattern in [
        r"^[\[(]", r"[\[\]]", r"[a&b]", r"[&]&", r"[]a]", r"\[[a]", r"[a\&&b]",
    ] {
        for dialect in REGEX_DIALECTS {
            assert!(regex_accepted(dialect, pattern), "{dialect:?} {pattern}");
        }
    }
}

#[test]
fn spark_accepts_a_quantified_non_capturing_group() {
    assert_eq!(
        convert(r#"name.matches("(?:ab)+")"#, &on(Dialect::Spark)).unwrap(),
        "name RLIKE '(?:ab)+'"
    );
}

#[test]
fn has_of_a_deep_json_path_on_bigquery_and_spark() {
    let options = |d| {
        Options::new().dialect(d).schema(
            "t",
            Schema::new(vec![FieldSchema::new("doc", "json").json(true)]),
        )
    };
    assert_eq!(
        convert("has(t.doc.a.b.c)", &options(Dialect::BigQuery)).unwrap(),
        "JSON_QUERY(t.doc, '$.a.b.c') IS NOT NULL"
    );
    assert_eq!(
        convert("has(t.doc.a.b.c)", &options(Dialect::Spark)).unwrap(),
        "map_contains_key(from_json(t.doc, 'STRUCT<`a`: STRUCT<`b`: MAP<STRING, STRING>>>').`a`.`b`, 'c')"
    );
}

#[test]
fn mysql_timestamp_literals_keep_their_fraction() {
    let mysql = Options::new().dialect(Dialect::MySql);
    for (literal, cast) in [
        ("2024-01-01T10:00:00Z", "DATETIME"),
        ("2024-01-01T10:00:00.000Z", "DATETIME"),
        ("2024-01-01T10:00:00.5Z", "DATETIME(6)"),
        ("2024-01-01T10:00:00.123456+02:00", "DATETIME(6)"),
    ] {
        assert_eq!(
            convert(&format!("timestamp(\"{literal}\") > created_at"), &mysql).unwrap(),
            format!("CAST('{literal}' AS {cast}) > created_at")
        );
    }
    // Not a literal: the form cannot depend on the value, and DATETIME(6)
    // keeps a fraction the string has.
    assert_eq!(
        convert("timestamp(name) > created_at", &mysql).unwrap(),
        "CAST(name AS DATETIME(6)) > created_at"
    );
}

#[test]
fn timestamp_of_an_int_is_unix_seconds() {
    // timestamp(n) of an int is n seconds after the epoch (SPEC.md,
    // "Timestamps from numbers"): an int or uint literal, int(x), a negation,
    // or arithmetic on ints. A string keeps the cast.
    let cases = [
        (Dialect::PostgreSql, "to_timestamp(1)"),
        (Dialect::DuckDb, "to_timestamp(1)"),
        (
            Dialect::MySql,
            "TIMESTAMP '1970-01-01 00:00:00' + INTERVAL 1 SECOND",
        ),
        (Dialect::OpenSearch, "FROM_UNIXTIME(1)"),
        (Dialect::BigQuery, "TIMESTAMP_SECONDS(1)"),
        (Dialect::Spark, "CAST(1 AS TIMESTAMP)"),
    ];
    for (dialect, want) in cases {
        let sql = convert("timestamp(1).getFullYear() == 1970", &on(dialect)).unwrap();
        assert!(sql.contains(want), "{dialect:?}: {sql}");
    }
    let with_age = |dialect| {
        Options::new().dialect(dialect).schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("name", "text"),
                FieldSchema::new("age", "int"),
            ]),
        )
    };
    let pg = with_age(Dialect::PostgreSql);
    for (cel, want) in [
        ("timestamp(1u) < created_at", "to_timestamp(1) < created_at"),
        (
            "timestamp(int(name)) < created_at",
            "to_timestamp(CAST(name AS BIGINT)) < created_at",
        ),
        (
            "timestamp(-age) < created_at",
            "to_timestamp(-age) < created_at",
        ),
        (
            "timestamp(age % 7 + 1) < created_at",
            "to_timestamp(MOD(age, 7) + 1) < created_at",
        ),
        (
            "timestamp(name) < created_at",
            "CAST(name AS TIMESTAMP WITH TIME ZONE) < created_at",
        ),
    ] {
        assert_eq!(convert(cel, &pg).unwrap(), want, "{cel}");
    }
    let sqlite = with_age(Dialect::Sqlite);
    assert_eq!(
        convert(r#"timestamp(age) + duration("1h") > created_at"#, &sqlite).unwrap(),
        "julianday(age, 'unixepoch', '+1 hours') > julianday(created_at)"
    );
    assert_eq!(
        convert("timestamp(age).getHours() == 1", &sqlite).unwrap(),
        "CAST(strftime('%H', datetime(age, 'unixepoch')) AS INTEGER) = 1"
    );
}

#[test]
fn durations_outside_timestamp_arithmetic() {
    // MySQL, SQLite and OpenSearch have no interval value that compares by
    // length (SPEC.md, "Durations outside timestamp arithmetic").
    for dialect in [Dialect::MySql, Dialect::Sqlite, Dialect::OpenSearch] {
        for cel in [
            r#"duration("1h") == duration("60m")"#,
            r#"duration("1h") < duration("2h")"#,
            r#"updated_at - created_at > duration("1h")"#,
            r#"(updated_at - created_at).getHours() > 1"#,
        ] {
            let err = convert(cel, &on(dialect)).unwrap_err();
            assert!(
                matches!(err, Error::UnsupportedDialectFeature(_)),
                "{dialect:?} {cel}: {err}"
            );
        }
        // Timestamp arithmetic is unchanged.
        assert!(convert(r#"created_at + duration("1h") > updated_at"#, &on(dialect)).is_ok());
    }
    assert_eq!(
        convert(
            r#"updated_at - created_at > duration("1h")"#,
            &on(Dialect::BigQuery)
        )
        .unwrap(),
        "updated_at - created_at > INTERVAL 1 HOUR"
    );
}

#[test]
fn timestamp_minus_a_shifted_timestamp_is_a_difference() {
    // created_at + duration("1h") is a timestamp, never the duration of a
    // shift: updated_at minus it is a timestamp difference, its right operand
    // in parentheses.
    let cel = r#"updated_at - (created_at + duration("1h")) == updated_at - (created_at - duration("2h"))"#;
    let options = |dialect| {
        Options::new().dialect(dialect).schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("created_at", "timestamp"),
                FieldSchema::new("updated_at", "timestamp"),
            ]),
        )
    };
    for (dialect, want) in [
        (
            Dialect::PostgreSql,
            "updated_at - (created_at + INTERVAL '1 HOUR') = updated_at - (created_at - INTERVAL '2 HOUR')",
        ),
        (
            Dialect::DuckDb,
            "updated_at - (created_at + INTERVAL 1 HOUR) = updated_at - (created_at - INTERVAL 2 HOUR)",
        ),
        (
            Dialect::Spark,
            "updated_at - (created_at + INTERVAL 1 HOUR) = updated_at - (created_at - INTERVAL 2 HOUR)",
        ),
        (
            Dialect::BigQuery,
            "updated_at - (TIMESTAMP_ADD(created_at, INTERVAL 1 HOUR)) = updated_at - (TIMESTAMP_SUB(created_at, INTERVAL 2 HOUR))",
        ),
    ] {
        assert_eq!(
            convert(cel, &options(dialect)).unwrap(),
            want,
            "{dialect:?}"
        );
    }
    for dialect in [Dialect::MySql, Dialect::Sqlite, Dialect::OpenSearch] {
        let err = convert(cel, &options(dialect)).unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedDialectFeature(_)),
            "{dialect:?}: {err}"
        );
    }
    // A duration plus a shifted timestamp is still a shift of the timestamp.
    assert_eq!(
        convert(
            r#"duration("1h") + (created_at + duration("2h")) > updated_at"#,
            &options(Dialect::BigQuery)
        )
        .unwrap(),
        "TIMESTAMP_ADD(TIMESTAMP_ADD(created_at, INTERVAL 2 HOUR), INTERVAL 1 HOUR) > updated_at"
    );
}

#[test]
fn size_of_a_map_filter_chain_is_guarded_on_its_source() {
    // The NULL-list guard follows chained map()/filter() receivers back to
    // the list they start from, in the function and the method form.
    let options = |dialect| {
        Options::new().dialect(dialect).schema(
            "t",
            Schema::new(vec![FieldSchema::new("arr", "text").repeated()]),
        )
    };
    for dialect in [
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
    ] {
        for cel in [
            r#"size(t.arr.filter(x, x != "bad").map(y, y)) == 0"#,
            r#"t.arr.filter(x, x != "bad").map(y, y).size() == 0"#,
            r#"size(t.arr.map(y, y).filter(x, x != "bad").map(z, z)) == 0"#,
        ] {
            let sql = convert(cel, &options(dialect)).unwrap();
            assert!(
                sql.starts_with("CASE WHEN t.arr IS NOT NULL THEN COALESCE(")
                    && sql.ends_with(" END = 0"),
                "{dialect:?} {cel}: {sql}"
            );
        }
    }
    // BigQuery stores no NULL array; Spark's array_size() is NULL for one.
    for dialect in [Dialect::BigQuery, Dialect::Spark] {
        let sql = convert(
            r#"size(t.arr.filter(x, x != "bad").map(y, y)) == 0"#,
            &options(dialect),
        )
        .unwrap();
        assert!(!sql.contains("CASE WHEN"), "{dialect:?}: {sql}");
    }
}

fn with_timestamps(dialect: Dialect) -> Options {
    Options::new().dialect(dialect).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("string_list", "text").repeated(),
            FieldSchema::new("created_at", "timestamp"),
            FieldSchema::new("updated_at", "timestamp"),
        ]),
    )
}

#[test]
fn compound_durations_are_duration_values() {
    // A sum, difference or negation of durations, or a timestamp difference
    // plus a duration, is a duration value; a timestamp plus or minus a
    // duration is a timestamp.
    let compound = [
        r#"duration("10s") + duration("1s") == duration("9s") + duration("2s")"#,
        r#"duration("10s") - duration("1s") > duration("1s")"#,
        r#"-duration("1s") < duration("0s")"#,
        r#"(updated_at - created_at) + duration("1s") > created_at - updated_at"#,
    ];
    for dialect in [Dialect::MySql, Dialect::Sqlite, Dialect::OpenSearch] {
        for cel in compound {
            let err = convert(cel, &with_timestamps(dialect)).unwrap_err();
            assert!(
                matches!(err, Error::UnsupportedDialectFeature(_)),
                "{dialect:?} {cel}: {err}"
            );
        }
        for cel in [
            r#"created_at + duration("1h") > updated_at"#,
            r#"created_at - duration("1h") + duration("2m") < updated_at"#,
            r#"duration("1h") + created_at > updated_at"#,
        ] {
            assert!(
                convert(cel, &with_timestamps(dialect)).is_ok(),
                "{dialect:?} {cel}"
            );
        }
    }
    assert_eq!(
        convert(compound[0], &with_timestamps(Dialect::PostgreSql)).unwrap(),
        "INTERVAL '10 SECOND' + INTERVAL '1 SECOND' = INTERVAL '9 SECOND' + INTERVAL '2 SECOND'"
    );
}

#[test]
fn a_long_chain_of_shifts_converts_quickly() {
    // Each operand of a move is classified once: a chain of 50 shifts took
    // time exponential in its length (about 4 s for 18 in a release build).
    let cel = format!(
        "created_at{} > updated_at",
        r#" + duration("1h")"#.repeat(50)
    );
    for (dialect, prefix) in [
        (Dialect::PostgreSql, "created_at + INTERVAL '1 HOUR' + "),
        (Dialect::Sqlite, "julianday(created_at, '+1 hours', "),
        (Dialect::BigQuery, "TIMESTAMP_ADD(TIMESTAMP_ADD("),
    ] {
        let start = std::time::Instant::now();
        let sql = convert(&cel, &with_timestamps(dialect).max_depth(500)).unwrap();
        let elapsed = start.elapsed();
        assert!(sql.starts_with(prefix), "{dialect:?}: {sql}");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "{dialect:?}: {elapsed:?}"
        );
    }
}

#[test]
fn int_valued_functions_and_methods_are_unix_seconds() {
    // size() and the timestamp accessors return an int.
    let pg = with_timestamps(Dialect::PostgreSql);
    for (cel, want) in [
        (
            "timestamp(size(string_list)) < created_at",
            "to_timestamp(CARDINALITY(string_list)) < created_at",
        ),
        (
            "timestamp(name.size()) < created_at",
            "to_timestamp(LENGTH(name)) < created_at",
        ),
        (
            "timestamp(created_at.getSeconds()) < created_at",
            "to_timestamp(FLOOR(EXTRACT(SECOND FROM created_at))) < created_at",
        ),
    ] {
        assert_eq!(convert(cel, &pg).unwrap(), want, "{cel}");
    }
    assert_eq!(
        convert(
            "timestamp(size(string_list)) < created_at",
            &with_timestamps(Dialect::Sqlite)
        )
        .unwrap(),
        "julianday(json_array_length(string_list), 'unixepoch') < julianday(created_at)"
    );
}

#[test]
fn exists_one_as_an_operand_of_a_comparison_is_parenthesized() {
    // `... = 1` would chain with the comparison: `active = x = 1`.
    let options = |dialect| {
        Options::new().dialect(dialect).schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("string_list", "text").repeated(),
                FieldSchema::new("active", "bool"),
                FieldSchema::new("name", "text"),
            ]),
        )
    };
    let spark = options(Dialect::Spark);
    for (cel, want) in [
        (
            r#"active == string_list.exists_one(x, x == "a")"#,
            "active = (array_size(filter(string_list, x -> x = 'a')) = 1)",
        ),
        (
            r#"string_list.exists_one(x, x == "a") == active"#,
            "(array_size(filter(string_list, x -> x = 'a')) = 1) = active",
        ),
        // Already in parentheses, at the top, or under AND: unchanged.
        (
            r#"string_list.exists_one(x, x == "a") != false"#,
            "(array_size(filter(string_list, x -> x = 'a')) = 1) != FALSE",
        ),
        (
            r#"string_list.exists_one(x, x == "a") && name == "b""#,
            "array_size(filter(string_list, x -> x = 'a')) = 1 AND name = 'b'",
        ),
    ] {
        assert_eq!(convert(cel, &spark).unwrap(), want, "{cel}");
    }
    // BigQuery's subquery form is unguarded and ends in = 1 too.
    assert_eq!(
        convert(
            r#"active == string_list.exists_one(x, x == "a")"#,
            &options(Dialect::BigQuery)
        )
        .unwrap(),
        "active = ((SELECT COUNT(*) FROM UNNEST(string_list) AS x WHERE x = 'a') = 1)"
    );
    // The guarded form is one term, CASE ... END.
    assert_eq!(
        convert(
            r#"active == string_list.exists_one(x, x == "a")"#,
            &options(Dialect::PostgreSql)
        )
        .unwrap(),
        "active = CASE WHEN string_list IS NOT NULL THEN (SELECT COUNT(*) FROM UNNEST(string_list) AS x WHERE x = 'a') = 1 END"
    );
}

#[test]
fn spark_length_of_a_computed_list_stays_null() {
    // A NULL list stays NULL: no COALESCE(array_size(...), 0). A conditional
    // with a list branch is a list, not a string.
    let spark = Options::new().dialect(Dialect::Spark).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("string_list", "text").repeated(),
            FieldSchema::new("active", "bool"),
        ]),
    );
    for (cel, want) in [
        (
            r#"size(active ? string_list : ["a"]) == 0"#,
            "CASE active WHEN TRUE THEN array_size(string_list) WHEN FALSE THEN array_size(array('a')) END = 0",
        ),
        (
            r#"size(string_list + ["a"]) == 0"#,
            "array_size(string_list || array('a')) = 0",
        ),
        (
            r#"size(["a", "b"]) == 2"#,
            "array_size(array('a', 'b')) = 2",
        ),
    ] {
        assert_eq!(convert(cel, &spark).unwrap(), want, "{cel}");
    }
}

#[test]
fn spark_null_safe_scope() {
    // An element is compared null-safely in the predicate of an exists()
    // away from the top, of every forall(), and in every lambda inside one,
    // whichever lambda binds it; not in a receiver lambda written before the
    // exists() binds its name.
    let spark = Options::new().dialect(Dialect::Spark).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("string_list", "text").repeated(),
        ]),
    );
    for (cel, want) in [
        (
            r#"![null].map(x, x == name + "!").exists(x, !x)"#,
            "NOT exists(transform(array(NULL), x -> x = concat(name, '!')), x -> NOT x)",
        ),
        (
            r#"!string_list.exists(x, x == name + "!")"#,
            "NOT exists(string_list, x -> CASE WHEN concat(name, '!') IS NOT NULL THEN x <=> concat(name, '!') END)",
        ),
        (
            r#"!string_list.exists(x, string_list.all(x, x == name + "!"))"#,
            "NOT exists(string_list, x -> forall(string_list, x -> CASE WHEN concat(name, '!') IS NOT NULL THEN x <=> concat(name, '!') END))",
        ),
    ] {
        assert_eq!(convert(cel, &spark).unwrap(), want, "{cel}");
    }
}

#[test]
fn timestamp_of_a_conditional_int_is_unix_seconds() {
    let options = |dialect| {
        Options::new().dialect(dialect).schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("active", "bool"),
                FieldSchema::new("name", "text"),
                FieldSchema::new("created_at", "timestamp"),
            ]),
        )
    };
    assert_eq!(
        convert(
            "timestamp(active ? 1704067200 : 1704153600) < created_at",
            &options(Dialect::PostgreSql)
        )
        .unwrap(),
        "to_timestamp(CASE active WHEN TRUE THEN 1704067200 WHEN FALSE THEN 1704153600 END) < created_at"
    );
    // A branch that is not an int keeps the cast.
    assert_eq!(
        convert(
            "timestamp(active ? 1704067200 : name) < created_at",
            &options(Dialect::PostgreSql)
        )
        .unwrap(),
        "CAST(CASE active WHEN TRUE THEN 1704067200 WHEN FALSE THEN name END AS TIMESTAMP WITH TIME ZONE) < created_at"
    );
}

#[test]
fn size_of_a_conditional_list_measures_each_branch() {
    // CASE c WHEN TRUE THEN size(a) WHEN FALSE THEN size(b) END: NULL for a
    // NULL condition or a NULL list column, 0 for an empty list (an empty
    // literal is 0, as PostgreSQL's ARRAY[] does not parse; an empty
    // map()/filter() is 0 through COALESCE), and the first dimension only
    // of a nested list (not CARDINALITY on PostgreSQL).
    let options = |dialect| {
        Options::new().dialect(dialect).schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("string_list", "text").repeated(),
                FieldSchema::new("active", "bool"),
            ]),
        )
    };
    let cases = [
        (
            Dialect::PostgreSql,
            r#"size(active ? string_list : []) == 0"#,
            "CASE active WHEN TRUE THEN CARDINALITY(string_list) WHEN FALSE THEN 0 END = 0",
        ),
        (
            Dialect::PostgreSql,
            r#"size(active ? [[1, 2], [3, 4]] : [[5, 6]]) == 2"#,
            "CASE active WHEN TRUE THEN COALESCE(ARRAY_LENGTH(ARRAY[ARRAY[1, 2], ARRAY[3, 4]], 1), 0) WHEN FALSE THEN COALESCE(ARRAY_LENGTH(ARRAY[ARRAY[5, 6]], 1), 0) END = 2",
        ),
        (
            Dialect::MySql,
            r#"size(active ? ["a"].filter(x, x == "b") : ["c"]) == 0"#,
            "CASE active WHEN TRUE THEN COALESCE(JSON_LENGTH((SELECT JSON_ARRAYAGG(x.`$value`) FROM JSON_TABLE(JSON_ARRAY('a'), '$[*]' COLUMNS(`$value` TEXT PATH '$')) AS x WHERE x.`$value` = 'b')), 0) WHEN FALSE THEN COALESCE(JSON_LENGTH(JSON_ARRAY('c')), 0) END = 0",
        ),
        (
            Dialect::Sqlite,
            r#"size(active ? string_list : ["a"]) == 0"#,
            "CASE active WHEN TRUE THEN json_array_length(string_list) WHEN FALSE THEN COALESCE(json_array_length(json_array('a')), 0) END = 0",
        ),
        (
            Dialect::DuckDb,
            r#"size(active ? string_list.filter(x, x == "z") : []) == 0"#,
            "CASE active WHEN TRUE THEN CASE WHEN string_list IS NOT NULL THEN COALESCE(array_length(ARRAY(SELECT x FROM UNNEST(string_list) AS _t(x) WHERE x = 'z')), 0) END WHEN FALSE THEN 0 END = 0",
        ),
    ];
    for (dialect, cel, want) in cases {
        assert_eq!(
            convert(cel, &options(dialect)).unwrap(),
            want,
            "{dialect:?} {cel}"
        );
    }
}

#[test]
fn size_of_nested_conditional_lists_counts_toward_the_depth_limit() {
    // Each conditional level counts one level, as visiting it does: the
    // same depth as indexing the same conditional. Up to now a depth limit
    // of 4 passed.
    let cel = r#"size(a ? (b ? [1] : [2]) : [3]) == 1"#;
    let options = |depth| {
        Options::new()
            .dialect(Dialect::PostgreSql)
            .max_depth(depth)
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("a", "bool"),
                    FieldSchema::new("b", "bool"),
                ]),
            )
    };
    for depth in [4, 5] {
        let err = convert(cel, &options(depth)).unwrap_err();
        assert!(matches!(err, Error::LimitExceeded(_)), "{depth}: {err}");
    }
    assert!(convert(cel, &options(6)).is_ok());
    assert!(convert(r#"(a ? (b ? [1] : [2]) : [3])[0] == 1"#, &options(5)).is_err());
}

fn with_ints(dialect: Dialect) -> Options {
    Options::new()
        .dialect(dialect)
        .json_variable("m", Some("int"))
        .schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("age", "int"),
                FieldSchema::new("score", "double"),
            ]),
        )
}

#[test]
fn integer_division() {
    // CEL's / between ints truncates and % takes the sign of the dividend
    // (SPEC.md, "Integer division"); a double literal keeps /.
    let pg = with_ints(Dialect::PostgreSql);
    for (cel, want) in [
        ("age / 2.0 == 1.0", "age / 2.0 = 1.0"),
        ("score / 2.0 == 1.0", "score / 2.0 = 1.0"),
        ("age / -7 == 1", "age / -7 = 1"),
        ("10 / age * 2 == 1", "10 / NULLIF(age, 0) * 2 = 1"),
        ("age % (age - 1) == 1", "MOD(age, NULLIF(age - 1, 0)) = 1"),
        (
            "m.one / m.two == 1",
            "CAST(m->>'one' AS BIGINT) / NULLIF(CAST(m->>'two' AS BIGINT), 0) = 1",
        ),
        // A JSON int keeps its numeric form outside / and %, and inside a
        // call that is not arithmetic.
        ("m.one * 2 == 1", "((m->>'one')::numeric) * 2 = 1"),
        (
            "timestamp(int(m.one)) == created_at",
            "to_timestamp(CAST((m->>'one')::numeric AS BIGINT)) = created_at",
        ),
    ] {
        assert_eq!(convert(cel, &pg).unwrap(), want, "{cel}");
    }
    for (dialect, want) in [
        (Dialect::MySql, "2 * (age DIV 3) = 1"),
        (Dialect::DuckDb, "2 * (age // 3) = 1"),
        (Dialect::Spark, "2 * (age div 3) = 1"),
        (Dialect::BigQuery, "2 * (DIV(age, 3)) = 1"),
        (Dialect::OpenSearch, "2 * (age / 3) = 1"),
    ] {
        assert_eq!(
            convert("2 * (age / 3) == 1", &with_ints(dialect)).unwrap(),
            want
        );
    }
    for cel in [
        "age / 0 == 1",
        "age % 0 == 1",
        "age / -0 == 1",
        "age / 0u == 1",
    ] {
        let err = convert(cel, &pg).unwrap_err();
        assert!(matches!(err, Error::InvalidArguments(_)), "{cel}: {err}");
    }
    // The literal divisor is bound as any int literal, with no NULLIF.
    let got = convert_parameterized("age / 7 == 4", &pg).unwrap();
    assert_eq!(got.sql, "age / $1 = $2");
}

#[test]
fn a_long_chain_of_divisions_converts_quickly() {
    // Whether an operand is an int is asked at every level of the chain; it
    // is memoized, so the chain is classified once.
    let cel = format!("age{} == 1", " / 2".repeat(120));
    let opts = with_ints(Dialect::MySql).max_depth(2000);
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            let start = std::time::Instant::now();
            let sql = convert(&cel, &opts).unwrap();
            assert!(sql.starts_with("age DIV 2 DIV 2"), "{sql}");
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn timestamps_moved_by_computed_durations() {
    // Each duration of a sum moves the timestamp in turn, with its sign in
    // the whole (SPEC.md, "A timestamp moved by a computed duration").
    let cel = r#"created_at - (duration("1h") - duration("1m")) < updated_at"#;
    for (dialect, want) in [
        (
            Dialect::PostgreSql,
            "created_at - INTERVAL '1 HOUR' + INTERVAL '1 MINUTE' < updated_at",
        ),
        (
            Dialect::Sqlite,
            "julianday(created_at, '-1 hours', '+1 minutes') < julianday(updated_at)",
        ),
        (
            Dialect::BigQuery,
            "TIMESTAMP_ADD(TIMESTAMP_SUB(created_at, INTERVAL 1 HOUR), INTERVAL 1 MINUTE) < updated_at",
        ),
    ] {
        assert_eq!(convert(cel, &with_timestamps(dialect)).unwrap(), want);
    }
    // Each sum a duration is taken out of counts toward the depth limit.
    let at = |depth: usize| {
        let cel = r#"created_at + (duration("1h") + duration("1m")) > updated_at"#;
        convert(cel, &with_timestamps(Dialect::PostgreSql).max_depth(depth))
    };
    assert!(at(4).is_ok());
    assert!(at(3).is_err());
    // A conditional duration is refused on MySQL, wherever it moves from.
    for cel in [
        r#"created_at + (name == "a" ? duration("1h") : duration("2h")) < updated_at"#,
        r#"created_at - (name == "a" ? duration("1h") : duration("2h")) < updated_at"#,
    ] {
        let err = convert(cel, &with_timestamps(Dialect::MySql)).unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedDialectFeature(_)),
            "{cel}: {err}"
        );
    }
    // A duration in a list, negated too, is a duration value.
    for dialect in [Dialect::MySql, Dialect::Sqlite, Dialect::OpenSearch] {
        let err = convert(
            r#"!(duration("1h") in [duration("60m")])"#,
            &with_timestamps(dialect),
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedDialectFeature(_)),
            "{dialect:?}"
        );
    }
}

#[test]
fn spark_failure_test_of_the_other_operand() {
    // An element compared with an operand that may fail in CEL is NULL where
    // the operand is (SPEC.md, "Comprehensions on Spark", "The other
    // operand").
    let spark = Options::new()
        .dialect(Dialect::Spark)
        .json_variable("page", Some("string"))
        .schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("name", "text"),
                FieldSchema::new("age", "int"),
                FieldSchema::new("active", "bool"),
                FieldSchema::new("string_list", "text").repeated(),
            ]),
        );
    for (cel, want) in [
        // A branch that fails is tested in its branch.
        (
            r#"!["a"].exists(x, x == (active ? page.t : "x"))"#,
            "NOT exists(array('a'), x -> CASE WHEN CASE active WHEN TRUE THEN get_json_object(page, '$.t') IS NOT NULL WHEN FALSE THEN TRUE END THEN x <=> (CASE active WHEN TRUE THEN get_json_object(page, '$.t') WHEN FALSE THEN 'x' END) END)",
        ),
        // A condition that is an operator is parenthesized.
        (
            r#"!["a"].exists(x, x == (age > 3 ? name : "x"))"#,
            "NOT exists(array('a'), x -> CASE WHEN (age > 3) IS NOT NULL THEN x <=> (CASE age > 3 WHEN TRUE THEN name WHEN FALSE THEN 'x' END) END)",
        ),
        // Every forall() is in scope, and so is every lambda inside one.
        (
            r#"string_list.all(x, x == name + "!")"#,
            "forall(string_list, x -> CASE WHEN concat(name, '!') IS NOT NULL THEN x <=> concat(name, '!') END)",
        ),
        (
            r#"!string_list.exists(y, string_list.filter(x, x == y + "!").size() > 0)"#,
            // filter() whose predicate has a failure test is one pass of
            // aggregate() (suite v0.23.0).
            "NOT exists(string_list, y -> array_size(aggregate(string_list, CAST(array() AS ARRAY<STRING>), (__result__, x) -> CASE CASE WHEN concat(y, '!') IS NOT NULL THEN x <=> concat(y, '!') END WHEN TRUE THEN concat(__result__, array(x)) WHEN FALSE THEN __result__ END)) > 0)",
        ),
        // At the top == keeps =.
        (
            r#"string_list.exists(x, x == name + "!")"#,
            "exists(string_list, x -> x = concat(name, '!'))",
        ),
    ] {
        assert_eq!(convert(cel, &spark).unwrap(), want, "{cel}");
    }
    // The tested operand's parameters are bound again.
    let got = convert_parameterized(r#"string_list.exists(x, x != name + "!")"#, &spark).unwrap();
    assert_eq!(
        got.sql,
        "exists(string_list, x -> CASE WHEN concat(name, ?) IS NOT NULL THEN NOT (x <=> concat(name, ?)) END)"
    );
    assert_eq!(got.params.len(), 2);
}

#[test]
fn integer_division_of_accessors_and_json_uints() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("u", Some("uint"))
            .schema(
                "people",
                Schema::new(vec![FieldSchema::new("created_at", "timestamp")]),
            )
    };
    // PostgreSQL's EXTRACT is a numeric, which / divides exactly: as an
    // operand of integer / (through arithmetic) it is cast, so that
    // created_at.getFullYear() / 100 is 20, not 20.24.
    for (cel, want) in [
        (
            "created_at.getFullYear() / 100 == 20",
            "CAST(EXTRACT(YEAR FROM created_at) AS BIGINT) / 100 = 20",
        ),
        (
            "(created_at.getFullYear() + 1) / 100 == 20",
            "(CAST(EXTRACT(YEAR FROM created_at) AS BIGINT) + 1) / 100 = 20",
        ),
        (
            "created_at.getMonth() / 2 == 1",
            "CAST(EXTRACT(MONTH FROM created_at) - 1 AS BIGINT) / 2 = 1",
        ),
        (
            "100 / created_at.getMonth() == 1",
            "100 / NULLIF(CAST(EXTRACT(MONTH FROM created_at) - 1 AS BIGINT), 0) = 1",
        ),
        // Outside / and % the accessor is unchanged.
        (
            "created_at.getFullYear() + 1 == 2025",
            "EXTRACT(YEAR FROM created_at) + 1 = 2025",
        ),
    ] {
        assert_eq!(
            convert(cel, &opts(Dialect::PostgreSql)).unwrap(),
            want,
            "{cel}"
        );
    }
    // An accessor of more than one term keeps its grouping in /.
    for (dialect, want) in [
        (
            Dialect::Sqlite,
            "(CAST(strftime('%m', created_at) AS INTEGER) - 1) / 2 = 1",
        ),
        (
            Dialect::MySql,
            "(EXTRACT(MONTH FROM created_at) - 1) DIV 2 = 1",
        ),
        (
            Dialect::DuckDb,
            "(EXTRACT(MONTH FROM created_at) - 1) // 2 = 1",
        ),
    ] {
        assert_eq!(
            convert("created_at.getMonth() / 2 == 1", &opts(dialect)).unwrap(),
            want
        );
    }
    // A JSON uint is cast to the unsigned type where there is one: SIGNED
    // overflows 9223372036854775808 on MySQL.
    for (dialect, want) in [
        (Dialect::MySql, "CAST(u->>'$.big' AS UNSIGNED) DIV 2 = 1"),
        (Dialect::DuckDb, "CAST(u->>'big' AS UBIGINT) // 2 = 1"),
    ] {
        assert_eq!(convert("u.big / 2u == 1u", &opts(dialect)).unwrap(), want);
    }
}

#[test]
fn review_fixes_for_suite_v0_21_0() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("m", Some("int"))
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("name", "text"),
                    FieldSchema::new("age", "int"),
                    FieldSchema::new("active", "bool"),
                    FieldSchema::new("created_at", "timestamp"),
                    FieldSchema::new("string_list", "text").repeated(),
                    FieldSchema::new("tags", "text").repeated(),
                    FieldSchema::new("members", "record")
                        .repeated()
                        .with_schema(vec![FieldSchema::new("name", "text")]),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // size() of a concatenation of nested lists counts the first dimension
    // on PostgreSQL (CARDINALITY counts every element).
    assert_eq!(
        at(Dialect::PostgreSql, "size([[1, 2]] + [[5, 6]]) == 2"),
        "CASE WHEN ARRAY[ARRAY[1, 2]] || ARRAY[ARRAY[5, 6]] IS NULL THEN NULL ELSE COALESCE(ARRAY_LENGTH(ARRAY[ARRAY[1, 2]] || ARRAY[ARRAY[5, 6]], 1), 0) END = 2"
    );
    // On MySQL an empty filter() in a concatenation is an empty list, and a
    // NULL list it starts from stays NULL.
    assert_eq!(
        at(
            Dialect::MySql,
            r#"size(string_list.filter(x, x != "a") + tags) == 0"#
        ),
        "JSON_LENGTH(JSON_MERGE_PRESERVE(CASE WHEN string_list IS NOT NULL THEN COALESCE((SELECT JSON_ARRAYAGG(x.`$value`) FROM JSON_TABLE(string_list, '$[*]' COLUMNS(`$value` TEXT PATH '$')) AS x WHERE NOT (x.`$value` <=> 'a')), JSON_ARRAY()) END, tags)) = 0"
    );
    // A conditional of durations in `in` is a duration value.
    for dialect in [Dialect::MySql, Dialect::Sqlite, Dialect::OpenSearch] {
        let err = convert(
            r#"(active ? duration("1h") : duration("2h")) in [duration("1h")]"#,
            &opts(dialect),
        )
        .unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedDialectFeature(_)),
            "{dialect:?}"
        );
    }
    // Spark: a field of a row-typed element has no failure test; a `!`
    // condition is parenthesized in its test.
    assert_eq!(
        at(
            Dialect::Spark,
            r#"!["a"].exists(x, people.members.exists(m, x == m.name))"#
        ),
        // A field of a row element is tested on the row (suite v0.22.0).
        "NOT exists(array('a'), x -> exists(people.members, m -> CASE WHEN m IS NOT NULL THEN x <=> m.name END))"
    );
    assert_eq!(
        at(
            Dialect::Spark,
            r#"!["a"].exists(x, x == (!active ? name : "x"))"#
        ),
        "NOT exists(array('a'), x -> CASE WHEN (NOT active) IS NOT NULL THEN x <=> (CASE NOT active WHEN TRUE THEN name WHEN FALSE THEN 'x' END) END)"
    );
    // SQLite's % takes two INTEGERs (suite v0.22.0; MOD() is a REAL).
    assert_eq!(
        at(Dialect::Sqlite, "(age % 4 + 1) / 2 == 1"),
        "(age % 4 + 1) / 2 = 1"
    );
    assert_eq!(at(Dialect::Sqlite, "age % 4 == 1"), "age % 4 = 1");
    // A conditional of JSON ints keeps the cast in its branches.
    assert_eq!(
        at(Dialect::PostgreSql, "(active ? m.one : m.two) / 2 == 0"),
        "(CASE active WHEN TRUE THEN CAST(m->>'one' AS BIGINT) WHEN FALSE THEN CAST(m->>'two' AS BIGINT) END) / 2 = 0"
    );
    assert_eq!(
        at(
            Dialect::BigQuery,
            "timestamp(active ? m.one : m.two) < created_at"
        ),
        "TIMESTAMP_SECONDS(CASE active WHEN TRUE THEN CAST(JSON_VALUE(m, '$.one') AS INT64) WHEN FALSE THEN CAST(JSON_VALUE(m, '$.two') AS INT64) END) < created_at"
    );
}

/// Suite v0.22.0 behaviour beyond its cases.
#[test]
fn suite_v0_22_0_fixes() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("u", Some("uint"))
            .json_variable("doc", Some("list<string>"))
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("name", "text"),
                    FieldSchema::new("adult", "bool"),
                    FieldSchema::new("active", "bool"),
                    FieldSchema::new("string_list", "text").repeated(),
                    FieldSchema::new("tags", "text").repeated(),
                    FieldSchema::new("grid", "text")
                        .repeated()
                        .element_type("list<text>"),
                ]),
            )
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("notes", "jsonb")
                        .repeated()
                        .json(true)
                        .element_type("text"),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    let err = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap_err().kind();

    // A chain of concatenations is guarded once, around the whole chain;
    // two literals take no guard.
    assert_eq!(
        at(Dialect::PostgreSql, r#""a" in string_list + tags + ["b"]"#),
        "'a' = ANY(CASE WHEN string_list IS NOT NULL AND tags IS NOT NULL THEN string_list || tags || ARRAY['b'] END)"
    );
    assert_eq!(
        at(Dialect::PostgreSql, "1 in [1] + [2, 3]"),
        "1 = ANY(ARRAY[1] || ARRAY[2, 3])"
    );
    // An empty literal operand is left out, nested too; [] + [] is [].
    assert_eq!(
        at(Dialect::Sqlite, "size([] + (string_list + [])) == 0"),
        "json_array_length(string_list) = 0"
    );
    assert_eq!(at(Dialect::PostgreSql, "size([] + []) == 0"), "0 = 0");
    // A repeated JSON column in a concatenation is tested.
    assert_eq!(
        at(Dialect::PostgreSql, r#"size(product.notes + ["x"]) == 1"#),
        "CARDINALITY(CASE WHEN product.notes IS NOT NULL THEN ARRAY(SELECT jsonb_array_elements_text(product.notes)) || ARRAY['x'] END) = 1"
    );
    // A conditional whose branches have no test (BigQuery) is tested on its
    // condition, in parentheses where it is an operator.
    assert_eq!(
        at(
            Dialect::BigQuery,
            r#"size((name == "a" ? string_list : tags).filter(x, x != "b")) == 0"#
        ),
        "CASE WHEN (name IS NOT DISTINCT FROM 'a') IS NOT NULL THEN ARRAY_LENGTH(ARRAY(SELECT x FROM UNNEST(CASE name IS NOT DISTINCT FROM 'a' WHEN TRUE THEN string_list WHEN FALSE THEN tags END) AS x WHERE x IS DISTINCT FROM 'b')) END = 0"
    );
    // Lists of lists: the number of inner lists; refused on BigQuery.
    assert_eq!(
        at(Dialect::PostgreSql, "size(grid) == 2"),
        "COALESCE(ARRAY_LENGTH(grid, 1), CARDINALITY(grid)) = 2"
    );
    assert_eq!(
        at(Dialect::DuckDb, "size(grid) == 2"),
        "array_length(grid) = 2"
    );
    assert_eq!(
        err(Dialect::BigQuery, "size(grid) == 2"),
        "unsupported-dialect-feature"
    );
    // JSON uints: exact casts everywhere they are used; refused on SQLite
    // and OpenSearch, and in a division on Spark.
    assert_eq!(
        at(Dialect::MySql, "u.k > 1u"),
        "CAST(u->>'$.k' AS UNSIGNED) > 1"
    );
    assert_eq!(
        at(Dialect::PostgreSql, "u.k / u.j == 1u"),
        "DIV(CAST(u->>'k' AS NUMERIC), NULLIF(CAST(u->>'j' AS NUMERIC), 0)) = 1"
    );
    assert_eq!(
        err(Dialect::Sqlite, "u.k > 1u"),
        "unsupported-dialect-feature"
    );
    assert_eq!(
        err(Dialect::OpenSearch, "u.k > 1u"),
        "unsupported-dialect-feature"
    );
    assert_eq!(
        err(Dialect::Spark, "u.k / 2u == 1u"),
        "unsupported-dialect-feature"
    );
    assert_eq!(
        at(Dialect::BigQuery, "u.k == 18446744073709551615u"),
        "CAST(JSON_VALUE(u, '$.k') AS NUMERIC) = NUMERIC '18446744073709551615'"
    );
    // Duration accessors are totals; in arithmetic, parenthesized where
    // more than one term.
    assert_eq!(
        at(
            Dialect::Spark,
            "(updated_at - created_at).getMinutes() * 2 == 90"
        ),
        "(unix_micros(timestamp_micros(0) + (updated_at - created_at)) div 60000000) * 2 = 90"
    );
    assert_eq!(
        at(Dialect::PostgreSql, r#"duration("2h").getHours() == 2"#),
        "TRUNC(EXTRACT(EPOCH FROM INTERVAL '2 HOUR') / 3600) = 2"
    );
    assert_eq!(
        err(Dialect::MySql, r#"duration("2h").getHours() == 2"#),
        "unsupported-dialect-feature"
    );
    // A JSON list index below a key.
    assert_eq!(
        at(Dialect::MySql, r#"doc.labels[2] == "x""#),
        "CASE WHEN JSON_TYPE(doc->'$.labels') = 'ARRAY' THEN doc->>'$.labels[2]' END = 'x'"
    );
    // NOT as an operand of <.
    assert_eq!(
        at(Dialect::PostgreSql, "active < !adult"),
        "active < (NOT adult)"
    );
    // SQLite % in a comparison of a sum.
    assert_eq!(
        at(Dialect::Sqlite, "(size(name) + 1) % 2 == 0"),
        "(LENGTH(name) + 1) % 2 = 0"
    );
}

#[test]
fn list_null_tests_stay_inside_the_depth_limit() {
    // T(l) of a chain of concatenations counts each one toward the depth
    // limit, as writing the chain does.
    let mut cel = String::from("string_list");
    for _ in 0..8 {
        cel = format!("(active ? {cel} : tags) + [\"x\"]");
    }
    let cel = format!("size({cel}) == 1");
    let opts = Options::new().schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("active", "bool"),
            FieldSchema::new("string_list", "text").repeated(),
            FieldSchema::new("tags", "text").repeated(),
        ]),
    );
    assert!(convert(&cel, &opts).is_ok());
    assert_eq!(
        convert(&cel, &opts.clone().max_depth(12))
            .unwrap_err()
            .kind(),
        "limit-exceeded"
    );
}

/// Review fixes to the suite v0.22.0 round.
#[test]
fn review_fixes_for_suite_v0_22_0() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("page", Some("string"))
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("name", "text"),
                    FieldSchema::new("string_list", "text").repeated(),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // A failure test in the filtered list does not guard the outer filter.
    assert_eq!(
        at(
            Dialect::Spark,
            "size(string_list.filter(x, x != page.title).filter(y, true)) == 0"
        ),
        "array_size(filter(aggregate(string_list, CAST(array() AS ARRAY<STRING>), (__result__, x) -> CASE CASE WHEN get_json_object(page, '$.title') IS NOT NULL THEN NOT (x <=> get_json_object(page, '$.title')) END WHEN TRUE THEN concat(__result__, array(x)) WHEN FALSE THEN __result__ END), y -> TRUE)) = 0"
    );
    // A concatenation written more than once is guarded each time.
    let split = at(
        Dialect::PostgreSql,
        r#"(["x"] + string_list).join(",").split(" ", 2)[0] == "x""#,
    );
    assert_eq!(split.matches("ARRAY['x'] || string_list").count(), 4);
    assert_eq!(
        split
            .matches("CASE WHEN string_list IS NOT NULL THEN ARRAY['x'] || string_list END")
            .count(),
        4
    );
    // An empty operand does not hide a filter() operand.
    let nested = r#"size((string_list.filter(x, x != "unique") + []) + ["z"]) == 1"#;
    assert_eq!(
        at(Dialect::MySql, nested),
        "JSON_LENGTH(JSON_MERGE_PRESERVE(CASE WHEN string_list IS NOT NULL THEN COALESCE((SELECT JSON_ARRAYAGG(x.`$value`) FROM JSON_TABLE(string_list, '$[*]' COLUMNS(`$value` TEXT PATH '$')) AS x WHERE NOT (x.`$value` <=> 'unique')), JSON_ARRAY()) END, JSON_ARRAY('z'))) = 1"
    );
    assert_eq!(
        at(Dialect::DuckDb, nested),
        "array_length(CASE WHEN string_list IS NOT NULL THEN ARRAY(SELECT x FROM UNNEST(string_list) AS _t(x) WHERE x IS DISTINCT FROM 'unique') END || ['z']) = 1"
    );
    // A duration total that is not an integer is cast in integer / and %.
    assert_eq!(
        at(Dialect::DuckDb, r#"duration("5s").getSeconds() / 2 == 2"#),
        "(epoch_us(INTERVAL 5 SECOND) // 1000000) // 2 = 2"
    );
    assert_eq!(
        at(
            Dialect::PostgreSql,
            r#"duration("5s").getSeconds() % 2 == 1"#
        ),
        "MOD(CAST(TRUNC(EXTRACT(EPOCH FROM INTERVAL '5 SECOND')) AS BIGINT), 2) = 1"
    );
    assert_eq!(
        at(Dialect::DuckDb, r#"duration("90m").getMinutes() == 90"#),
        "epoch_us(INTERVAL 90 MINUTE) // 60000000 = 90"
    );
}

#[test]
fn concatenations_with_empty_lists_and_lists_of_lists_keep_null() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .schema(
                "product",
                Schema::new(vec![FieldSchema::new("sizes", "text").repeated()]),
            )
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("matrix", "text")
                        .repeated()
                        .element_type("list<string>"),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // A native field joined with [] is the field: NULL for a NULL list, no
    // COALESCE.
    assert_eq!(
        at(Dialect::PostgreSql, "size(product.sizes + []) == 0"),
        "CARDINALITY(product.sizes) = 0"
    );
    assert_eq!(
        at(Dialect::PostgreSql, "size([] + product.sizes) == 0"),
        "CARDINALITY(product.sizes) = 0"
    );
    // A list of lists joined with a literal: NULL for a NULL matrix (the
    // concatenation is guarded, and the nested length keeps NULL).
    assert_eq!(
        at(Dialect::PostgreSql, r#"size(matrix + [["x", "y"]]) == 2"#),
        "CASE WHEN CASE WHEN matrix IS NOT NULL THEN matrix || ARRAY[ARRAY['x', 'y']] END IS NULL THEN NULL ELSE COALESCE(ARRAY_LENGTH(CASE WHEN matrix IS NOT NULL THEN matrix || ARRAY[ARRAY['x', 'y']] END, 1), 0) END = 2"
    );
    // BigQuery has no list of lists, wherever the column is.
    assert_eq!(
        convert(
            r#"size(matrix + [["x", "y"]]) == 2"#,
            &opts(Dialect::BigQuery)
        )
        .unwrap_err()
        .kind(),
        "unsupported-dialect-feature"
    );
}

#[test]
fn typed_json_list_index_and_dropped_empty_operand() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("doc", Some("list<string>"))
            .json_variable("nd", Some("list<int>"))
            .schema(
                "people",
                Schema::new(vec![FieldSchema::new("string_list", "text").repeated()]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // An element of a list of ints is a number.
    assert_eq!(
        at(Dialect::PostgreSql, "nd.nums[0] == 1"),
        "(CASE WHEN jsonb_typeof(nd->'nums') = 'array' THEN nd->'nums'->>0 END)::numeric = 1"
    );
    assert_eq!(
        at(Dialect::PostgreSql, "nd.nums[0] / 2 == 1"),
        "CAST(CASE WHEN jsonb_typeof(nd->'nums') = 'array' THEN nd->'nums'->>0 END AS BIGINT) / 2 = 1"
    );
    assert_eq!(
        at(Dialect::MySql, "nd.nums[0] == 1"),
        "(CASE WHEN JSON_TYPE(nd->'$.nums') = 'ARRAY' THEN nd->>'$.nums[0]' END) + 0 = 1"
    );
    // A string element on the right of || is parenthesized on PostgreSQL.
    assert_eq!(
        at(Dialect::PostgreSql, r#""prefix" + doc.labels[0] == "px""#),
        "'prefix' || (CASE WHEN jsonb_typeof(doc->'labels') = 'array' THEN doc->'labels'->>0 END) = 'px'"
    );
    assert_eq!(
        at(Dialect::PostgreSql, r#"doc.labels[0] != "x""#),
        "CASE WHEN jsonb_typeof(doc->'labels') = 'array' THEN doc->'labels'->>0 END != 'x'"
    );
    // The NULL-list guard stays once [] is dropped.
    assert_eq!(
        at(Dialect::Sqlite, r#"!("a" in string_list + [])"#),
        "NOT (CASE WHEN string_list IS NOT NULL THEN 'a' IN (SELECT value FROM json_each(string_list)) END)"
    );
}

#[test]
fn json_lists_in_concatenations_and_map_transform_scope() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("doc", Some("list<string>"))
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("notes", "jsonb")
                        .repeated()
                        .json(true)
                        .element_type("text"),
                    FieldSchema::new("sizes", "text").repeated(),
                ]),
            )
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("string_list", "text").repeated(),
                    FieldSchema::new("tags", "text").repeated(),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // A list held in JSON is the dialect's native list in a concatenation.
    assert_eq!(
        at(
            Dialect::PostgreSql,
            r#""x" in product.notes + product.sizes"#
        ),
        "'x' = ANY(CASE WHEN product.notes IS NOT NULL AND product.sizes IS NOT NULL THEN ARRAY(SELECT jsonb_array_elements_text(product.notes)) || product.sizes END)"
    );
    assert_eq!(
        at(Dialect::PostgreSql, r#""x" in doc.labels + ["y"]"#),
        "'x' = ANY(CASE WHEN doc->'labels' IS NOT NULL THEN ARRAY(SELECT jsonb_array_elements_text(doc->'labels')) || ARRAY['y'] END)"
    );
    assert_eq!(
        at(Dialect::DuckDb, r#"size(product.notes + ["x"]) == 1"#),
        "array_length(CAST(product.notes AS VARCHAR[]) || ['x']) = 1"
    );
    assert_eq!(
        at(Dialect::MySql, r#"size(product.notes + ["x"]) == 1"#),
        "JSON_LENGTH(JSON_MERGE_PRESERVE(product.notes, JSON_ARRAY('x'))) = 1"
    );
    // A string JSON element on the right of ||.
    assert_eq!(
        at(Dialect::PostgreSql, r#""x" + doc.labels[0] == "xy""#),
        "'x' || (CASE WHEN jsonb_typeof(doc->'labels') = 'array' THEN doc->'labels'->>0 END) = 'xy'"
    );
    // A map() transform is read in its scope: tags is the element there.
    assert_eq!(
        at(Dialect::BigQuery, "size(string_list.map(tags, tags)) == 2"),
        "ARRAY_LENGTH(ARRAY(SELECT tags FROM UNNEST(string_list) AS tags)) = 2"
    );
    assert_eq!(
        convert(
            "size(string_list.map(x, [x])) == 2",
            &opts(Dialect::BigQuery)
        )
        .unwrap_err()
        .kind(),
        "unsupported-dialect-feature"
    );
}

#[test]
fn membership_in_a_concatenation_below_the_top_is_guarded() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("doc", Some("list<string>"))
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("notes", "jsonb")
                        .repeated()
                        .json(true)
                        .element_type("text"),
                    FieldSchema::new("sizes", "text").repeated(),
                ]),
            )
            .schema(
                "people",
                Schema::new(vec![FieldSchema::new("string_list", "text").repeated()]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // DuckDB's x = ANY(NULL) is false.
    assert_eq!(
        at(Dialect::DuckDb, r#"!("y" in string_list + ["z"])"#),
        "NOT (CASE WHEN string_list IS NOT NULL THEN 'y' = ANY(string_list || ['z']) END)"
    );
    assert_eq!(
        at(Dialect::DuckDb, r#""y" in string_list + ["z"]"#),
        "'y' = ANY(string_list || ['z'])"
    );
    assert_eq!(
        at(Dialect::DuckDb, r#"!("y" in product.sizes + ["z"])"#),
        "NOT (CASE WHEN product.sizes IS NOT NULL THEN 'y' = ANY(product.sizes || ['z']) END)"
    );
    assert_eq!(
        at(Dialect::DuckDb, r#"!("y" in doc.labels + ["z"])"#),
        "NOT (CASE WHEN (doc->'labels') IS NOT NULL THEN 'y' = ANY((CAST(doc->'labels' AS VARCHAR[])) || ['z']) END)"
    );
    assert_eq!(
        at(Dialect::DuckDb, r#"!("y" in ["a"] + ["z"])"#),
        "NOT ('y' = ANY(['a'] || ['z']))"
    );
    // BigQuery: a JSON list may be NULL, a list column may not.
    assert_eq!(
        at(Dialect::BigQuery, r#"!("y" in product.notes + ["z"])"#),
        "NOT (CASE WHEN product.notes IS NOT NULL THEN 'y' IN UNNEST(JSON_VALUE_ARRAY(product.notes) || ['z']) END)"
    );
    assert_eq!(
        at(Dialect::BigQuery, r#"!("y" in string_list + ["z"])"#),
        "NOT ('y' IN UNNEST(string_list || ['z']))"
    );
}

#[test]
fn a_json_list_of_numbers_is_a_typed_native_array() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("nd", Some("list<int>"))
            .json_variable("doc", Some("list<string>"))
            .json_variable("ranks", None)
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("nums", "jsonb")
                        .repeated()
                        .json(true)
                        .element_type("int"),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // Declared numbers: a native array of their type (suite v0.23.0).
    assert_eq!(
        at(Dialect::PostgreSql, "size(nd.nums + [1]) == 2"),
        "CARDINALITY(CASE WHEN nd->'nums' IS NOT NULL THEN CAST(ARRAY(SELECT jsonb_array_elements_text(nd->'nums')) AS BIGINT[]) || ARRAY[1] END) = 2"
    );
    assert_eq!(
        at(Dialect::DuckDb, "size(product.nums + [1]) == 2"),
        "array_length(CAST(product.nums AS BIGINT[]) || [1]) = 2"
    );
    assert_eq!(
        at(Dialect::BigQuery, "1 in nd.nums"),
        "1 IN UNNEST(ARRAY(SELECT CAST(e AS INT64) FROM UNNEST(JSON_VALUE_ARRAY(JSON_QUERY(nd, '$.nums'))) AS e))"
    );
    assert_eq!(
        at(Dialect::Spark, "size(nd.nums + [1]) == 2"),
        "array_size(from_json(get_json_object(nd, '$.nums'), 'ARRAY<BIGINT>') || array(1)) = 2"
    );
    for dialect in [
        Dialect::PostgreSql,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
    ] {
        // A dyn variable has no element type for a native array.
        assert_eq!(
            convert("size(ranks + [1]) == 2", &opts(dialect))
                .unwrap_err()
                .kind(),
            "unsupported-dialect-feature",
            "{dialect:?}"
        );
        // A list of strings is concatenated.
        assert!(convert(r#"size(doc.labels + ["x"]) == 2"#, &opts(dialect)).is_ok());
    }
    // MySQL's lists are JSON arrays: no conversion, no refusal.
    assert_eq!(
        at(Dialect::MySql, "size(nd.nums + [1]) == 2"),
        "JSON_LENGTH(JSON_MERGE_PRESERVE(nd->'$.nums', JSON_ARRAY(1))) = 2"
    );
    assert_eq!(
        at(Dialect::MySql, "size(ranks + [1]) == 2"),
        "JSON_LENGTH(JSON_MERGE_PRESERVE(ranks, JSON_ARRAY(1))) = 2"
    );
}

#[test]
fn an_int_from_a_call_on_a_string_is_added_not_concatenated() {
    // A string literal inside a call whose result is a number (an accessor,
    // size(), int(), indexOf()) does not make `+` string concatenation.
    let minutes = r#"duration("90m").getMinutes() + 1 > 0"#;
    let hours = r#"timestamp("2024-01-01T00:00:00Z").getHours() + 1 > 0"#;
    let seconds = r#"duration("90s").getSeconds() + 2 > 0"#;
    let cases: &[(&str, Dialect, &str)] = &[
        (
            minutes,
            Dialect::PostgreSql,
            "TRUNC(EXTRACT(EPOCH FROM INTERVAL '90 MINUTE') / 60) + 1 > 0",
        ),
        (
            minutes,
            Dialect::DuckDb,
            "(epoch_us(INTERVAL 90 MINUTE) // 60000000) + 1 > 0",
        ),
        (
            minutes,
            Dialect::BigQuery,
            "DIV(UNIX_MICROS(TIMESTAMP_MICROS(0) + INTERVAL 90 MINUTE), 60000000) + 1 > 0",
        ),
        (
            minutes,
            Dialect::Spark,
            "(unix_micros(timestamp_micros(0) + INTERVAL 90 MINUTE) div 60000000) + 1 > 0",
        ),
        (
            seconds,
            Dialect::PostgreSql,
            "TRUNC(EXTRACT(EPOCH FROM INTERVAL '90 SECOND')) + 2 > 0",
        ),
        (
            seconds,
            Dialect::DuckDb,
            "(epoch_us(INTERVAL 90 SECOND) // 1000000) + 2 > 0",
        ),
        (
            seconds,
            Dialect::BigQuery,
            "DIV(UNIX_MICROS(TIMESTAMP_MICROS(0) + INTERVAL 90 SECOND), 1000000) + 2 > 0",
        ),
        (
            seconds,
            Dialect::Spark,
            "(unix_micros(timestamp_micros(0) + INTERVAL 90 SECOND) div 1000000) + 2 > 0",
        ),
        (
            hours,
            Dialect::PostgreSql,
            "EXTRACT(HOUR FROM CAST('2024-01-01T00:00:00Z' AS TIMESTAMP WITH TIME ZONE)) + 1 > 0",
        ),
        (
            hours,
            Dialect::MySql,
            "EXTRACT(HOUR FROM CAST('2024-01-01T00:00:00Z' AS DATETIME)) + 1 > 0",
        ),
        (
            hours,
            Dialect::Sqlite,
            "CAST(strftime('%H', datetime('2024-01-01T00:00:00Z')) AS INTEGER) + 1 > 0",
        ),
        (
            hours,
            Dialect::DuckDb,
            "EXTRACT(HOUR FROM CAST('2024-01-01T00:00:00Z' AS TIMESTAMPTZ)) + 1 > 0",
        ),
        (
            hours,
            Dialect::BigQuery,
            "EXTRACT(HOUR FROM CAST('2024-01-01T00:00:00Z' AS TIMESTAMP)) + 1 > 0",
        ),
        (
            hours,
            Dialect::Spark,
            "EXTRACT(HOUR FROM CAST('2024-01-01T00:00:00Z' AS TIMESTAMP)) + 1 > 0",
        ),
        (
            hours,
            Dialect::OpenSearch,
            "EXTRACT(HOUR FROM CAST('2024-01-01T00:00:00Z' AS TIMESTAMP)) + 1 > 0",
        ),
        (
            r#"size("abc") + 1 > 0"#,
            Dialect::PostgreSql,
            "LENGTH('abc') + 1 > 0",
        ),
        (
            r#"size("abc") + 1 > 0"#,
            Dialect::MySql,
            "CHAR_LENGTH('abc') + 1 > 0",
        ),
        (
            r#""abc".size() + 1 > 0"#,
            Dialect::Spark,
            "LENGTH('abc') + 1 > 0",
        ),
        (
            r#"int("5") + 1 > 0"#,
            Dialect::MySql,
            "CAST('5' AS SIGNED) + 1 > 0",
        ),
        (
            r#"int("5") + 1 > 0"#,
            Dialect::OpenSearch,
            "CAST('5' AS LONG) + 1 > 0",
        ),
        (
            r#"double("1.5") + 1.0 > 0.0"#,
            Dialect::Sqlite,
            "CAST('1.5' AS REAL) + 1.0 > 0.0",
        ),
        (
            r#"(name == "a" ? 1 : 2) + 1 > 0"#,
            Dialect::Spark,
            "(CASE name <=> 'a' WHEN TRUE THEN 1 WHEN FALSE THEN 2 END) + 1 > 0",
        ),
        (r#"m["k"] + 1 > 0"#, Dialect::MySql, "m.k + 1 > 0"),
        (
            r#"name.indexOf("a") + 1 > 0"#,
            Dialect::PostgreSql,
            "CASE WHEN POSITION('a' IN name) > 0 THEN POSITION('a' IN name) - 1 ELSE -1 END + 1 > 0",
        ),
        // string() and a conditional with a string branch still concatenate.
        (
            r#"string(age) + "x" == "1x""#,
            Dialect::PostgreSql,
            "CAST(age AS TEXT) || 'x' = '1x'",
        ),
        (
            r#"string(age) + name == "1x""#,
            Dialect::Spark,
            "concat(CAST(age AS STRING), name) = '1x'",
        ),
        (
            r#"name.lowerAscii() + name == "aa""#,
            Dialect::PostgreSql,
            "LOWER(name) || name = 'aa'",
        ),
        (
            r#"(age > 1 ? "x" : name) + name == "z""#,
            Dialect::MySql,
            "CONCAT((CASE age > 1 WHEN TRUE THEN 'x' WHEN FALSE THEN name END), name) = 'z'",
        ),
    ];
    for (cel, dialect, want) in cases {
        let options = Options::new().dialect(*dialect);
        assert_eq!(
            &convert(cel, &options).unwrap(),
            want,
            "{cel} on {dialect:?}"
        );
    }
}

#[test]
fn an_index_is_a_string_where_its_list_holds_strings() {
    // `+` of an element is string concatenation where the list's elements
    // may be strings, and addition where they are numbers; the other
    // operand is a bare column, with no literal in the `+`.
    let schema = Schema::new(vec![
        FieldSchema::new("string_list", "text").repeated(),
        FieldSchema::new("scores", "bigint").repeated(),
        FieldSchema::new("name", "text"),
        FieldSchema::new("age", "bigint"),
        FieldSchema::new("items", "jsonb").repeated().json(true),
    ]);
    let strings = [
        r#"["a"].filter(x, true)[0] + name == "ab""#,
        r#"name.split(",")[0] + name == "ab""#,
        r#"string_list[0] + name == "ab""#,
        r#"string_list.filter(s, s != "")[0] + name == "ab""#,
        r#"string_list.map(s, s)[0] + name == "ab""#,
        r#"scores.map(s, string(s))[0] + name == "ab""#,
        r#"[["a"]][0][0] + name == "ab""#,
        r#"(age > 1 ? string_list : ["b"])[0] + name == "ab""#,
        r#"(string_list + ["b"])[0] + name == "ab""#,
        r#"tags.labels[0] + name == "ab""#,
        r#"scores.map(y, tags.labels[0])[0] + name == "ab""#,
    ];
    let numbers = [
        "scores[0] + age > 1",
        "scores.map(s, s * 2)[0] + age > 1",
        // The iteration variable hides the JSON variable of its name.
        "items.map(x, x.score)[0] + 1 > 1",
        "scores.map(tags, tags.labels[0])[0] + age > 1",
    ];
    for dialect in [
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
        Dialect::OpenSearch,
    ] {
        let options = Options::new()
            .dialect(dialect)
            .schema("t", schema.clone())
            .json_variable("x", Some("string"))
            .json_variable("tags", Some("list<string>"));
        let sqls = |cel: &'static str| {
            [
                convert(cel, &options),
                convert_parameterized(cel, &options).map(|c| c.sql),
            ]
            .into_iter()
            .filter_map(move |r| match r {
                Ok(sql) => Some(sql),
                Err(Error::UnsupportedDialectFeature(_)) => None,
                Err(e) => panic!("{cel} on {dialect:?}: {e}"),
            })
            .collect::<Vec<_>>()
        };
        let concatenates = |sql: &str| sql.contains(" || name") || sql.contains(", name)");
        for cel in strings {
            for sql in sqls(cel) {
                assert!(
                    concatenates(&sql) && !sql.contains(" + name"),
                    "{cel} on {dialect:?}: {sql}"
                );
            }
        }
        for cel in numbers {
            for sql in sqls(cel) {
                assert!(sql.contains(" + "), "{cel} on {dialect:?}: {sql}");
                assert!(
                    !sql.contains("||") && !sql.to_lowercase().contains("concat("),
                    "{cel} on {dialect:?}: {sql}"
                );
            }
        }
    }
    let options = Options::new()
        .dialect(Dialect::Spark)
        .schema("t", schema.clone());
    assert_eq!(
        convert(r#"["a"].filter(x, true)[0] + name == "ab""#, &options).unwrap(),
        "concat(get(filter(array('a'), x -> TRUE), 0), name) = 'ab'"
    );
    let options = Options::new().schema("t", schema);
    assert_eq!(
        convert(r#"string_list[0] + name == "ab""#, &options).unwrap(),
        "string_list[1] || name = 'ab'"
    );
    assert_eq!(
        convert("scores[0] + age > 1", &options).unwrap(),
        "scores[1] + age > 1"
    );
}

#[test]
fn suite_v0_23_0_forms() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("labels", None)
            .json_variable("page", Some("string"))
            .json_variable("doc", Some("list<string>"))
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("name", "text"),
                    FieldSchema::new("page", "jsonb"),
                    FieldSchema::new("string_list", "text").repeated(),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // A dyn JSON variable is read as a list under a key.
    assert_eq!(
        at(Dialect::PostgreSql, r#""z" in labels"#),
        "CASE jsonb_typeof(labels) WHEN 'array' THEN 'z' = ANY(ARRAY(SELECT jsonb_array_elements_text(labels))) WHEN 'object' THEN labels->'z' IS NOT NULL END"
    );
    assert_eq!(
        at(Dialect::PostgreSql, "labels[0] > 2"),
        "(CASE WHEN jsonb_typeof(labels) = 'array' THEN labels->>0 END)::numeric > 2"
    );
    // A JSON string value beside a text column is concatenated.
    assert_eq!(
        at(Dialect::Spark, r#"name + page.title == "x""#),
        "concat(name, get_json_object(page, '$.title')) = 'x'"
    );
    // On PostgreSQL an iteration variable with the name of a variable of the
    // environment names the column of jsonb_array_elements_text too.
    assert_eq!(
        at(
            Dialect::PostgreSql,
            r#"doc.labels.exists(page, page == "x")"#
        ),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(doc->'labels') AS page(page) WHERE page = 'x')"
    );
    // A Spark filter() whose predicate can fail grows linearly with depth.
    let filters = |n: usize| {
        format!(
            "size(string_list{}) == 0",
            ".filter(x, x != page.title)".repeat(n)
        )
    };
    let one = at(Dialect::Spark, &filters(1)).len();
    let three = at(Dialect::Spark, &filters(3)).len();
    assert!(three < 4 * one, "{one} {three}");
    // A long literal is refused by the parameterized conversion too.
    let long = format!(r#"name == "{}""#, "a".repeat(60_000));
    for dialect in Dialect::ALL {
        assert_eq!(
            convert(&long, &opts(*dialect)).unwrap_err().kind(),
            "limit-exceeded"
        );
        assert_eq!(
            convert_parameterized(&long, &opts(*dialect))
                .unwrap_err()
                .kind(),
            "limit-exceeded"
        );
    }
}

#[test]
fn text_family_columns_are_strings_for_plus() {
    let schema = |t: &str| {
        Options::new().schema(
            "t",
            Schema::new(vec![
                FieldSchema::new("a", t),
                FieldSchema::new("b", "text"),
            ]),
        )
    };
    for t in [
        "VARCHAR(255)",
        "Character Varying",
        "character  varying(10)",
        "bpchar",
        "CHAR(1)",
        "longtext",
        "keyword",
        "String",
    ] {
        assert_eq!(
            convert("t.a + t.b == 'x'", &schema(t)).unwrap(),
            "t.a || t.b = 'x'",
            "{t}"
        );
    }
    // A column with no declared type, or a type outside the family, is not a
    // string, and says nothing of `+`.
    for t in ["", "bigint", "varbinary", "characters"] {
        assert_eq!(
            convert("t.a + t.a == 2", &schema(t)).unwrap(),
            "t.a + t.a = 2",
            "{t}"
        );
    }
}

#[test]
fn spark_filter_accumulator_avoids_an_aliased_column() {
    let options = Options::new()
        .dialect(Dialect::Spark)
        .json_variable("page", Some("string"))
        .column_alias("c", "__result__")
        .schema(
            "t",
            Schema::new(vec![
                FieldSchema::new("l", "text")
                    .repeated()
                    .element_type("text"),
                FieldSchema::new("c", "text"),
            ]),
        );
    let sql = convert(
        "size(l.filter(x, x != page.title && c == 'a')) == 1",
        &options,
    )
    .unwrap();
    assert!(sql.contains("(__result_1__, x) ->"), "{sql}");
    // Where no identifier has the name, it is __result__.
    let sql = convert("size(l.filter(x, x != page.title)) == 1", &options).unwrap();
    assert!(sql.contains("(__result__, x) ->"), "{sql}");
}

#[test]
fn suite_v0_24_0_forms() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("labels", None)
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("metadata", "jsonb").json(true),
                    FieldSchema::new("keywords", "jsonb").repeated().json(true),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // A JSON null element is tested for under a JSON key and in an untyped
    // repeated JSON column too, an index being a path step.
    assert_eq!(
        at(Dialect::PostgreSql, r#"product.metadata.labels[0] != "x""#),
        "CASE WHEN jsonb_typeof(CASE WHEN jsonb_typeof(product.metadata->'labels') = 'array' THEN product.metadata->'labels'->0 END) = 'null' THEN TRUE ELSE CASE WHEN jsonb_typeof(product.metadata->'labels') = 'array' THEN product.metadata->'labels'->>0 END != 'x' END"
    );
    assert_eq!(
        at(Dialect::MySql, r#"product.metadata.labels[0] != "x""#),
        "CASE WHEN JSON_TYPE(CASE WHEN JSON_TYPE(product.metadata->'$.labels') = 'ARRAY' THEN product.metadata->'$.labels[0]' END) = 'NULL' THEN TRUE ELSE CASE WHEN JSON_TYPE(product.metadata->'$.labels') = 'ARRAY' THEN product.metadata->>'$.labels[0]' END != 'x' END"
    );
    assert_eq!(
        at(Dialect::Sqlite, r#"product.keywords[1] != "y""#),
        "CASE WHEN json_type(product.keywords, '$[1]') = 'null' THEN TRUE ELSE json_extract(product.keywords, '$[1]') != 'y' END"
    );
    // At the top, == keeps its form.
    assert_eq!(
        at(Dialect::PostgreSql, r#"labels[0] == "x""#),
        "CASE WHEN jsonb_typeof(labels) = 'array' THEN labels->>0 END = 'x'"
    );
    // exists_one() over map() of a NULL list is guarded like all().
    assert_eq!(
        at(
            Dialect::PostgreSql,
            r#"!labels.map(x, x).exists_one(y, y == "x")"#
        ),
        "NOT (CASE WHEN labels IS NOT NULL THEN (SELECT COUNT(*) FROM UNNEST(ARRAY(SELECT x FROM jsonb_array_elements_text(labels) AS x(x))) AS y WHERE y = 'x') = 1 END)"
    );
    // An untyped repeated JSON column is refused in a concatenation where
    // lists are native, and joined as JSON on MySQL.
    for dialect in [
        Dialect::PostgreSql,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
    ] {
        assert_eq!(
            convert(r#"size(product.keywords + ["x"]) == 1"#, &opts(dialect))
                .unwrap_err()
                .kind(),
            "unsupported-dialect-feature",
            "{dialect:?}"
        );
    }
    assert_eq!(
        at(Dialect::MySql, r#"size(product.keywords + ["x"]) == 1"#),
        "JSON_LENGTH(JSON_MERGE_PRESERVE(product.keywords, JSON_ARRAY('x'))) = 1"
    );
}

#[test]
fn declared_variables_name_the_postgresql_column() {
    let options = Options::new()
        .json_variable("labels", None)
        .variables(["labels", "flag"]);
    assert_eq!(
        convert(r#"labels.exists(flag, flag == "x")"#, &options).unwrap(),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS flag(flag) WHERE flag = 'x')"
    );
    let without = Options::new().json_variable("labels", None);
    assert_eq!(
        convert(r#"labels.exists(flag, flag == "x")"#, &without).unwrap(),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS flag(flag) WHERE flag = 'x')"
    );
}

#[test]
fn spark_filter_accumulator_sees_names_in_maps() {
    let options = Options::new()
        .dialect(Dialect::Spark)
        .json_variable("page", Some("string"))
        .column_alias("c", "__result__")
        .schema(
            "t",
            Schema::new(vec![
                FieldSchema::new("l", "text")
                    .repeated()
                    .element_type("text"),
                FieldSchema::new("c", "text"),
            ]),
        );
    for cel in [
        r#"size(l.filter(x, x != page.title && {"k": c} == {"k": x})) == 1"#,
        r#"size(l.filter(x, x != page.title && {c: 1} == {x: 1})) == 1"#,
        r#"size(l.filter(x, x != page.title && [c] == [x])) == 1"#,
    ] {
        let sql = convert(cel, &options).unwrap();
        assert!(sql.contains("(__result_1__, x) ->"), "{cel}: {sql}");
    }
}

#[test]
fn json_null_index_test_reads_the_storage_type() {
    // A JSON variable is jsonb, whether or not its values are declared.
    let options = Options::new().json_variable("doc", None);
    assert_eq!(
        convert(r#"doc.labels[0] != "x""#, &options).unwrap(),
        "CASE WHEN jsonb_typeof(CASE WHEN jsonb_typeof(doc->'labels') = 'array' THEN doc->'labels'->0 END) = 'null' THEN TRUE ELSE CASE WHEN jsonb_typeof(doc->'labels') = 'array' THEN doc->'labels'->>0 END != 'x' END"
    );
    let options = Options::new().schema(
        "t",
        Schema::new(vec![
            FieldSchema::new("j", "json").json(false),
            FieldSchema::new("r", "json").repeated().json(false),
        ]),
    );
    assert_eq!(
        convert(r#"t.j.labels[0] != "x" && t.r[1] != "y""#, &options).unwrap(),
        "CASE WHEN json_typeof(t.j->'labels'->0) = 'null' THEN TRUE ELSE t.j->'labels'->>0 != 'x' END AND CASE WHEN json_typeof(t.r->1) = 'null' THEN TRUE ELSE t.r->>1 != 'y' END"
    );
}

#[test]
fn a_string_typed_json_list_index_takes_no_null_test() {
    let options = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("doc", Some("list<string>"))
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("tags", "jsonb")
                        .repeated()
                        .json(true)
                        .element_type("text"),
                    FieldSchema::new("slugs", "jsonb")
                        .repeated()
                        .json(true)
                        .element_type("character varying(20)"),
                ]),
            )
    };
    for (cel, want) in [
        (
            r#"product.tags[0] != "x""#,
            "get_json_object(product.tags, '$[0]') != 'x'",
        ),
        (
            r#"product.slugs[0] != "x""#,
            "get_json_object(product.slugs, '$[0]') != 'x'",
        ),
        (
            r#"doc.labels[0] != "x""#,
            "get_json_object(doc, '$.labels[0]') != 'x'",
        ),
    ] {
        assert_eq!(
            convert(cel, &options(Dialect::Spark)).unwrap(),
            want,
            "{cel}"
        );
    }
}

#[test]
fn duckdb_json_null_index_test_parenthesizes_a_chain() {
    let options = Options::new().dialect(Dialect::DuckDb).schema(
        "product",
        Schema::new(vec![FieldSchema::new("metadata", "json").json(false)]),
    );
    assert_eq!(
        convert(r#"product.metadata.labels[0] != "x""#, &options).unwrap(),
        "CASE WHEN json_type((product.metadata->'labels'->0)) = 'NULL' THEN TRUE ELSE (product.metadata->'labels'->>0) != 'x' END"
    );
}

#[test]
fn undeclared_variables_count_only_the_expression_names() {
    // Without declared names, the names the expression uses and its
    // enclosing iteration variables are taken, compared without regard to
    // ASCII case, and not every field of the schemas (SPEC.md,
    // "Environments", "Variable names").
    let options = Options::new().json_variable("labels", None).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("age", "bigint"),
            FieldSchema::new("name", "text"),
        ]),
    );
    let at = |cel: &str| convert(cel, &options).unwrap();
    // A schema field the expression does not use is not taken.
    assert_eq!(
        at(r#"labels.exists(age, age == "x")"#),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS age(age) WHERE age = 'x')"
    );
    // One it uses is, in any case.
    assert_eq!(
        at(r#"labels.exists(AGE, AGE == "x") && age > 1"#),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS AGE(AGE) WHERE AGE = 'x') AND age > 1"
    );
    // A name bound inside the expression is not used free.
    assert_eq!(
        at(r#"labels.exists(name, name == "x") && labels.exists(y, y == "z")"#),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS name(name) WHERE name = 'x') AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS y(y) WHERE y = 'z')"
    );
    // An enclosing iteration variable is taken, in any case.
    assert_eq!(
        at(r#"["outer"].exists(X, labels.exists(x, x == "z"))"#),
        "EXISTS (SELECT 1 FROM UNNEST(ARRAY['outer']) AS X WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS x(x) WHERE x = 'z'))"
    );
    // JSON variables are declared names.
    assert_eq!(
        at(r#"labels.exists(LABELS, LABELS == "x")"#),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS LABELS(LABELS) WHERE LABELS = 'x')"
    );
    // Declared names are compared without regard to case too; with them,
    // the expression's own names do not count.
    let declared = options.clone().variables(["age"]);
    assert_eq!(
        convert(r#"labels.exists(AGE, AGE == "x")"#, &declared).unwrap(),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS AGE(AGE) WHERE AGE = 'x')"
    );
    assert_eq!(
        convert(r#"labels.exists(name, name == "x")"#, &declared).unwrap(),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS name(name) WHERE name = 'x')"
    );
}

#[test]
fn spark_filter_accumulator_names_ignore_case() {
    let options = Options::new()
        .dialect(Dialect::Spark)
        .json_variable("page", Some("string"))
        .column_alias("c", "__RESULT__")
        .schema(
            "t",
            Schema::new(vec![
                FieldSchema::new("l", "text")
                    .repeated()
                    .element_type("text"),
                FieldSchema::new("c", "text"),
                FieldSchema::new("__Result_1__", "text"),
            ]),
        );
    let at = |cel: &str| convert(cel, &options).unwrap();
    // An aliased column in capitals takes __result__.
    let sql = at("size(l.filter(x, x != page.title && c == 'a')) == 1");
    assert!(sql.contains("(__result_1__, x) ->"), "{sql}");
    // So do an iteration variable and a column in mixed case.
    let sql =
        at("size(l.filter(__RESULT__, __RESULT__ != page.title && __Result_1__ == 'a')) == 1");
    assert!(sql.contains("(__result_2__, __RESULT__) ->"), "{sql}");
    // CEL scoping stays case-sensitive: an inner __RESULT__ does not bind
    // __result__, which is still the column's name.
    let options = options
        .column_alias("d", "__result__")
        .schema("u", Schema::new(vec![FieldSchema::new("d", "text")]));
    let sql = convert(
        "size(l.filter(x, x != page.title && l.exists(__RESULT__, d == __RESULT__))) == 1",
        &options,
    )
    .unwrap();
    assert!(sql.contains("(__result_1__, x) ->"), "{sql}");
}

#[test]
fn spark_filter_accumulator_naming_is_linear_in_a_deep_chain() {
    // A chain of filter()s as deep as comprehensions may nest, each written
    // as aggregate() over the one below and each with a long predicate,
    // beside a column aliased like the accumulator that the expression never
    // uses, and one it uses at the bottom of the chain. Naming each
    // accumulator reads the names below it once, memoized by node, and
    // passes over a subtree with no such name; before, an aliased column,
    // used or not, made every level walk everything below it.
    const LEVELS: usize = 3;
    const TERMS: usize = 200;
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(|| {
            for bottom in ["l", "l + [c]"] {
                let options = Options::new()
                    .dialect(Dialect::Spark)
                    .json_variable("page", Some("string"))
                    .column_alias("unused", "__result_1__")
                    .column_alias("c", "__result__")
                    .max_depth(usize::MAX)
                    .max_output_length(usize::MAX)
                    .schema(
                        "t",
                        Schema::new(vec![
                            FieldSchema::new("l", "text")
                                .repeated()
                                .element_type("text"),
                            FieldSchema::new("c", "text"),
                            FieldSchema::new("unused", "text"),
                        ]),
                    );
                let pred = (0..TERMS)
                    .map(|i| format!(r#"x != "v{i}""#))
                    .chain(["x != page.title".to_string()])
                    .collect::<Vec<_>>()
                    .join(" && ");
                let mut cel = format!("({bottom})");
                for _ in 0..LEVELS {
                    cel.push_str(&format!(".filter(x, {pred})"));
                }
                let cel = format!("size({cel}) == 1");
                let sql = convert(&cel, &options).unwrap();
                let expected = if bottom == "l" {
                    "(__result__, x) ->"
                } else {
                    // __result__ is taken, and __result_1__, unused, is not.
                    "(__result_1__, x) ->"
                };
                assert_eq!(sql.matches(expected).count(), LEVELS, "{bottom}: {sql}");
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn suite_v0_25_0_forms() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("slots", None)
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("pair", "jsonb").json(true),
                    FieldSchema::new("slug", "text"),
                    FieldSchema::new("price", "double precision"),
                    FieldSchema::new("labels", "text")
                        .repeated()
                        .element_type("text"),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    // An element of a list of scalars beside a dyn value takes the form for
    // two values that can be null, on Spark too (no case covers it).
    assert_eq!(
        at(
            Dialect::PostgreSql,
            "product.labels.exists(x, x == product.pair.a)"
        ),
        "EXISTS (SELECT 1 FROM UNNEST(product.labels) AS x WHERE CASE WHEN x IS NULL OR jsonb_typeof(product.pair->'a') = 'null' THEN x IS NULL AND jsonb_typeof(product.pair->'a') = 'null' ELSE x = product.pair->>'a' END)"
    );
    assert_eq!(
        at(
            Dialect::Spark,
            "product.labels.exists(x, x != product.pair.a)"
        ),
        "exists(product.labels, x -> CASE WHEN x IS NULL OR schema_of_variant(variant_get(parse_json(product.pair), '$.a')) = 'VOID' THEN NOT (x IS NULL AND schema_of_variant(variant_get(parse_json(product.pair), '$.a')) = 'VOID') ELSE x != get_json_object(product.pair, '$.a') END)"
    );
    // An index into a dyn list beside a column, on Spark.
    assert_eq!(
        at(Dialect::Spark, "slots[0] != product.slug"),
        "CASE WHEN schema_of_variant(variant_get(parse_json(slots), '$[0]')) = 'VOID' OR product.slug IS NULL THEN NOT (schema_of_variant(variant_get(parse_json(slots), '$[0]')) = 'VOID' AND product.slug IS NULL) ELSE get_json_object(slots, '$[0]') != product.slug END"
    );
    // Arithmetic may fail but is never null: the JSON-null branch requires
    // it to be present; == at the top keeps its form.
    assert_eq!(
        at(Dialect::PostgreSql, "product.pair.a != product.price + 1.0"),
        "CASE WHEN jsonb_typeof(product.pair->'a') = 'null' AND product.price + 1.0 IS NOT NULL THEN TRUE ELSE (product.pair->>'a')::numeric != product.price + 1.0 END"
    );
    assert_eq!(
        at(Dialect::PostgreSql, "product.pair.a == product.price + 1.0"),
        "(product.pair->>'a')::numeric = product.price + 1.0"
    );
    // A constant takes no presence test.
    assert_eq!(
        at(Dialect::PostgreSql, r#"product.pair.a != "x""#),
        "CASE WHEN jsonb_typeof(product.pair->'a') = 'null' THEN TRUE ELSE product.pair->>'a' != 'x' END"
    );
    // OpenSearch cannot tell a JSON null from a missing key, at the top too.
    assert_eq!(
        convert("product.pair.a == product.slug", &opts(Dialect::OpenSearch))
            .unwrap_err()
            .kind(),
        "unsupported-dialect-feature"
    );
}

#[test]
fn suite_v0_26_0_forms() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("labels", None)
            .schema(
                "product",
                Schema::new(vec![
                    FieldSchema::new("meta", "jsonb").json(true),
                    FieldSchema::new("tags", "jsonb").json(true).repeated(),
                ]),
            )
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("age", "bigint"),
                    FieldSchema::new("name", "text"),
                    FieldSchema::new("mark", "text"),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();

    // An iteration variable that differs only in case from a name read in
    // its comprehension takes the first free generated name, which skips
    // generated names already taken, in any case (Y_2 after y_1).
    assert_eq!(
        at(
            Dialect::PostgreSql,
            r#"["a"].exists(y, ["b"].exists(Y, Y == y)) && ["c"].exists(Y, labels.exists(y, y == Y))"#
        ),
        "EXISTS (SELECT 1 FROM UNNEST(ARRAY['a']) AS y WHERE EXISTS (SELECT 1 FROM UNNEST(ARRAY['b']) AS Y_1 WHERE Y_1 IS NOT DISTINCT FROM y)) AND EXISTS (SELECT 1 FROM UNNEST(ARRAY['c']) AS Y WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS y_2(y_2) WHERE y_2 IS NOT DISTINCT FROM Y))"
    );
    // Declared variable names are taken, in any case.
    let declared = opts(Dialect::PostgreSql).variables(["age", "AGE_1"]);
    assert_eq!(
        convert(r#"labels.exists(AGE, AGE == "x" || age > 40)"#, &declared).unwrap(),
        "EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS AGE_2(AGE_2) WHERE AGE_2 = 'x' OR age > 40)"
    );
    // Where the other name is not read inside, or is the same name, which
    // CEL hides, nothing is renamed.
    assert_eq!(
        at(
            Dialect::Spark,
            r#"["a"].exists(X, labels.exists(x, x == "z")) && ["a"].exists(x, ["b"].exists(x, x == "b"))"#
        ),
        "exists(array('a'), X -> exists(from_json(labels, 'ARRAY<STRING>'), x -> x = 'z')) AND exists(array('a'), x -> exists(array('b'), x -> x = 'b'))"
    );

    // OpenSearch refuses == and != of two columns wherever they are; an
    // operand that is any other expression is not a column.
    for cel in ["name == mark", "name != mark", "!(name == mark)"] {
        assert_eq!(
            convert(cel, &opts(Dialect::OpenSearch)).unwrap_err().kind(),
            "unsupported-dialect-feature",
            "{cel}"
        );
    }
    assert_eq!(at(Dialect::OpenSearch, r#"name != "x""#), "NOT name = 'x'");

    // exists_one() over a list of scalars whose predicate compares the
    // element with a dyn value takes the form of a list of objects (no case
    // covers it).
    assert_eq!(
        at(
            Dialect::Spark,
            "product.tags.exists_one(t, t == product.meta.brand)"
        ),
        "CASE WHEN forall(from_json(product.tags, 'ARRAY<STRING>'), t -> (CASE WHEN t IS NULL OR schema_of_variant(variant_get(parse_json(product.meta), '$.brand')) = 'VOID' THEN t IS NULL AND schema_of_variant(variant_get(parse_json(product.meta), '$.brand')) = 'VOID' ELSE t = get_json_object(product.meta, '$.brand') END) IS NOT NULL) THEN array_size(filter(from_json(product.tags, 'ARRAY<STRING>'), t -> CASE WHEN t IS NULL OR schema_of_variant(variant_get(parse_json(product.meta), '$.brand')) = 'VOID' THEN t IS NULL AND schema_of_variant(variant_get(parse_json(product.meta), '$.brand')) = 'VOID' ELSE t = get_json_object(product.meta, '$.brand') END)) = 1 END"
    );
    assert!(
        at(
            Dialect::Sqlite,
            "product.tags.exists_one(t, t == product.meta.brand)"
        )
        .starts_with("(SELECT CASE WHEN COUNT(*) = COUNT(")
    );

    // One JSON path on SQLite and Spark, an index into a nested list too.
    assert_eq!(
        at(Dialect::Sqlite, r#"product.meta.a.b[0] == "x""#),
        "json_extract(product.meta, '$.a.b[0]') = 'x'"
    );
    assert_eq!(
        at(Dialect::Spark, r#"product.meta.a.b[0] == "x""#),
        "get_json_object(product.meta, '$.a.b[0]') = 'x'"
    );

    // BigQuery indexes every list with SAFE_OFFSET.
    assert_eq!(
        at(Dialect::BigQuery, r#"["a", "b"][1] == name"#),
        "['a', 'b'][SAFE_OFFSET(1)] = name"
    );
}

#[test]
fn suite_v0_27_0_forms() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("labels", None)
            .schema(
                "people",
                Schema::new(vec![
                    FieldSchema::new("age", "bigint"),
                    FieldSchema::new("adult", "boolean"),
                    FieldSchema::new("name", "text"),
                    FieldSchema::new("mark", "text"),
                    FieldSchema::new("string_list", "text")
                        .repeated()
                        .element_type("text"),
                ]),
            )
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();

    // A generated name longer than the dialect's limit has its base
    // truncated to leave room for its suffix, and a truncated name must still
    // be free: PostgreSQL 63 bytes, MySQL 256, BigQuery 300, none on SQLite,
    // DuckDB and Spark.
    let long = |n: usize| "l".repeat(n);
    let cel = |inner: &str| {
        let taken = &inner[..inner.len().min(61)];
        format!(
            r#"["x"].exists({outer}, ["q"].exists({taken}_1, labels.exists({inner}, {inner} == {outer})))"#,
            outer = inner.to_ascii_uppercase(),
        )
    };
    let pg = at(Dialect::PostgreSql, &cel(&long(62)));
    assert!(
        pg.contains(&format!(" AS {0}_2({0}_2) WHERE", long(61))),
        "{pg}"
    );
    for (dialect, limit) in [
        (Dialect::MySql, Some(256)),
        (Dialect::BigQuery, Some(300)),
        (Dialect::Sqlite, None),
        (Dialect::DuckDb, None),
        (Dialect::Spark, None),
    ] {
        // A CEL name past the limit is refused; take the longest allowed.
        let name = long(limit.map_or(400, |l| l - 1));
        let sql = at(dialect, &cel(&name));
        let expected = match limit {
            Some(limit) => format!("{}_1", long(limit - 2)),
            None => format!("{name}_1"),
        };
        assert!(sql.contains(&format!("{expected} ")), "{dialect:?}: {sql}");
        assert!(!sql.contains(&format!("{expected}l")), "{dialect:?}: {sql}");
    }

    // An iteration variable is an alias, so it meets the dialect's limit for
    // an alias, not MySQL's 64 for a column; a CEL name past it is refused,
    // renamed or not (SPEC.md, "Limits", "Identifier length").
    let exists = |var: &str| format!(r#"string_list.exists({var}, {var} == "b")"#);
    let case = |var: &str| {
        format!(
            r#"["x"].exists({outer}, labels.exists({var}, {var} == {outer}))"#,
            outer = var.to_ascii_uppercase(),
        )
    };
    for (dialect, limit) in [
        (Dialect::PostgreSql, Some(63)),
        (Dialect::MySql, Some(256)),
        (Dialect::BigQuery, Some(300)),
        (Dialect::Sqlite, None),
        (Dialect::DuckDb, None),
        (Dialect::Spark, None),
    ] {
        let fits = long(limit.unwrap_or(1000));
        assert!(
            convert(&exists(&fits), &opts(dialect)).is_ok(),
            "{dialect:?}"
        );
        if let Some(limit) = limit {
            for cel in [exists(&long(limit + 1)), case(&long(limit + 1))] {
                assert!(
                    matches!(
                        convert(&cel, &opts(dialect)),
                        Err(Error::InvalidFieldName(_))
                    ),
                    "{dialect:?}: {cel}"
                );
            }
        }
    }
    assert!(convert(&exists(&long(100)), &opts(Dialect::MySql)).is_ok());

    // It meets the field-name rules too, read or not, written or not: a
    // reserved word is refused, never written as `AS select`, and renaming
    // does not hide it (v0.29.0).
    for dialect in [
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
        Dialect::OpenSearch,
    ] {
        for cel in [
            exists("select"),
            exists("SELECT"),
            "[1, 2].exists(select, true)".to_string(),
            case("select"),
        ] {
            assert!(
                matches!(
                    convert(&cel, &opts(dialect)),
                    Err(Error::InvalidFieldName(_))
                ),
                "{dialect:?}: {cel}"
            );
        }
    }
    // Only the dialect's own words: `user` is reserved on PostgreSQL and
    // Spark, not on MySQL.
    assert!(convert(&case("user"), &opts(Dialect::PostgreSql)).is_err());
    assert!(convert(&exists("user"), &opts(Dialect::MySql)).is_ok());

    // A variable written with a column name (column_alias) is that name in
    // SQL: an iteration variable equal to it, exactly or ignoring case, is
    // renamed, and generated names skip it.
    for column in ["usr_name", "USR_NAME"] {
        let options = opts(Dialect::PostgreSql).column_alias("name", column);
        assert_eq!(
            convert("string_list.exists(usr_name, usr_name == name)", &options).unwrap(),
            format!(
                "EXISTS (SELECT 1 FROM UNNEST(string_list) AS usr_name_1 WHERE usr_name_1 IS NOT DISTINCT FROM {column})"
            )
        );
    }
    let options = opts(Dialect::PostgreSql).column_alias("mark", "Y_1");
    assert_eq!(
        convert(
            r#"["c"].exists(Y, labels.exists(y, y == Y && mark == "m"))"#,
            &options
        )
        .unwrap(),
        "EXISTS (SELECT 1 FROM UNNEST(ARRAY['c']) AS Y WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(labels) AS y_2(y_2) WHERE y_2 IS NOT DISTINCT FROM Y AND Y_1 = 'm'))"
    );
    // With declared variables, every aliased column name is taken.
    let options = opts(Dialect::PostgreSql)
        .variables(["labels", "people"])
        .column_alias("unused", "y_1");
    assert!(
        convert(r#"["c"].exists(Y, labels.exists(y, y == Y))"#, &options)
            .unwrap()
            .contains("AS y_2(y_2) WHERE y_2 IS NOT DISTINCT FROM Y"),
    );

    // == of two columns or elements is null-safe at the top; beside a
    // literal it keeps =.
    assert_eq!(
        at(Dialect::DuckDb, "name == mark && age == 1"),
        "name IS NOT DISTINCT FROM mark AND age = 1"
    );
    assert_eq!(
        at(Dialect::Spark, "string_list.exists(x, x == name)"),
        "exists(string_list, x -> x <=> name)"
    );

    // Spark: filter(), the filter of a three-argument map() and the count
    // of exists_one() keep plain filter() only where the predicate cannot be
    // NULL where CEL fails.
    assert_eq!(
        at(
            Dialect::Spark,
            r#"size(string_list.filter(x, x == name || !(x != "a") && true)) == 1"#
        ),
        "array_size(filter(string_list, x -> x <=> name OR NOT (NOT (x <=> 'a')) AND TRUE)) = 1"
    );
    assert_eq!(
        at(Dialect::Spark, r#"string_list.map(x, adult, x + "!")"#),
        "transform(aggregate(string_list, CAST(array() AS ARRAY<STRING>), (__result__, x) -> CASE adult WHEN TRUE THEN concat(__result__, array(x)) WHEN FALSE THEN __result__ END), x -> concat(x, '!'))"
    );
    assert_eq!(
        at(Dialect::Spark, r#"string_list.map(x, x == "a", x + "!")"#),
        "transform(filter(string_list, x -> x = 'a'), x -> concat(x, '!'))"
    );
    assert_eq!(
        at(Dialect::Spark, "string_list.exists_one(x, adult)"),
        "CASE WHEN forall(string_list, x -> (adult) IS NOT NULL) THEN array_size(filter(string_list, x -> adult)) = 1 END"
    );
    assert_eq!(
        at(Dialect::Spark, "string_list.exists_one(x, x == name)"),
        "array_size(filter(string_list, x -> x <=> name)) = 1"
    );
}

#[test]
fn case_renaming_is_linear() {
    // A long expression full of names that differ only in case, with
    // comprehensions nested as deep as allowed: each node is read by at most
    // as many comprehensions as enclose it.
    const TERMS: usize = 2000;
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(|| {
            let options = Options::new()
                .dialect(Dialect::PostgreSql)
                .json_variable("labels", None)
                .max_depth(usize::MAX)
                .max_output_length(usize::MAX);
            let pred = (0..TERMS)
                .map(|i| format!(r#"(z == "v{i}" || Z == "w{i}")"#))
                .collect::<Vec<_>>()
                .join(" && ");
            let cel =
                format!(r#"["a"].exists(Z, ["b"].exists(Y, labels.exists(z, {pred} && y == Y)))"#);
            let start = std::time::Instant::now();
            let sql = convert(&cel, &options).unwrap();
            assert!(sql.contains("AS z_1(z_1) WHERE"), "{}", &sql[..300]);
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "{:?}",
                start.elapsed()
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn suite_v0_30_0_names_and_reserved_words() {
    let opts = |dialect| {
        Options::new().dialect(dialect).schema(
            "people",
            Schema::new(vec![
                FieldSchema::new("age", "bigint"),
                FieldSchema::new("name", "text"),
                FieldSchema::new("string_list", "text")
                    .repeated()
                    .element_type("text"),
            ]),
        )
    };
    let refused = |dialect, cel: &str| {
        matches!(
            convert(cel, &opts(dialect)),
            Err(Error::InvalidFieldName(_))
        )
    };

    // Names come first: every form that folds an empty literal list checks
    // the iteration variables of the chain down to the `[]` (SPEC.md, "Empty
    // lists"). `user` is reserved on PostgreSQL and Spark, not on MySQL.
    for cel in [
        "[].exists(user, true)",
        "![].all(user, false)",
        "[].map(user, user).exists(x, x == name)",
        "[].filter(x, true).exists(user, user == name)",
        r#"name in [].map(user, user + "!")"#,
        "size([].map(x, x).filter(user, true)) == 0",
        "size(string_list + [].map(user, user)) == 1",
        "string_list + [].filter(user, true) == string_list",
    ] {
        for dialect in [Dialect::PostgreSql, Dialect::Spark] {
            assert!(refused(dialect, cel), "{dialect:?}: {cel}");
        }
        assert!(convert(cel, &opts(Dialect::MySql)).is_ok(), "{cel}");
        let ok = cel.replace("user", "usr");
        assert!(convert(&ok, &opts(Dialect::PostgreSql)).is_ok(), "{ok}");
    }

    // SPEC's lists, and only them: a word on the dialect's list is refused
    // as a loop variable and as a column; a word off it is accepted.
    let exists = |var: &str| format!(r#"string_list.exists({var}, {var} == "b")"#);
    for (dialect, refused_words, accepted_words) in [
        (
            Dialect::PostgreSql,
            &["system_user", "lateral", "Verbose"][..],
            &["update", "index", "values"][..],
        ),
        (
            Dialect::MySql,
            &["qualify", "master_bind", "update"],
            &["user", "plan"],
        ),
        (
            Dialect::Sqlite,
            &["update", "values", "nothing"],
            &["key", "action", "replace", "plan"],
        ),
        (
            Dialect::DuckDb,
            &["qualify", "glob", "pivot"],
            &["update", "map", "current_date"],
        ),
        (
            Dialect::BigQuery,
            &["qualify", "graph_table"],
            &["alter", "insert"],
        ),
        (
            Dialect::Spark,
            &["user", "lateral", "percentile_cont"],
            &["hour", "month", "update", "array"],
        ),
        (
            Dialect::OpenSearch,
            &["score", "match_phrase"],
            &["hour", "month", "left", "first"],
        ),
    ] {
        for word in refused_words {
            assert!(refused(dialect, &exists(word)), "{dialect:?}: {word}");
            let column = Options::new().dialect(dialect).column_alias("name", *word);
            assert!(
                matches!(
                    convert(r#"name == "a""#, &column),
                    Err(Error::InvalidFieldName(_))
                ),
                "{dialect:?}: column {word}"
            );
        }
        for word in accepted_words {
            assert!(
                convert(&exists(word), &opts(dialect)).is_ok(),
                "{dialect:?}: {word}"
            );
            let column = Options::new().dialect(dialect).column_alias("name", *word);
            assert!(
                convert(r#"name == "a""#, &column).is_ok(),
                "{dialect:?}: column {word}"
            );
        }
    }
}

/// SPEC.md, "JSON key chains": a string index of a JSON value is the field
/// of its name, so a chain in any mix of the two forms gives the field
/// chain's SQL in every context, on a `dyn` variable, a `jsonb` column and a
/// `json` column.
#[test]
fn key_chains_give_the_field_chain() {
    let options = |dialect: Dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .schema(
                "t",
                Schema::new(vec![
                    FieldSchema::new("doc", "jsonb").json(true),
                    FieldSchema::new("jdoc", "json").json(false),
                ]),
            )
    };
    let pairs = [
        (r#"tree["a"]["b"] != "x""#, r#"tree.a.b != "x""#),
        (r#"!(tree["a"].b == "x")"#, r#"!(tree.a.b == "x")"#),
        (r#"tree.a["n"] > 4"#, "tree.a.n > 4"),
        (r#"has(tree["a"].b)"#, "has(tree.a.b)"),
        (r#"size(tree["a"]["l"]) == 0"#, "size(tree.a.l) == 0"),
        (r#""q" in tree["a"].l"#, r#""q" in tree.a.l"#),
        (
            r#"tree["a"]["l"].exists(x, x == "p")"#,
            r#"tree.a.l.exists(x, x == "p")"#,
        ),
        (r#"tree["a"]["l"][0] == "p""#, r#"tree.a.l[0] == "p""#),
        (
            r#"tree["a"]["b"].startsWith("x")"#,
            r#"tree.a.b.startsWith("x")"#,
        ),
        (r#"t.doc["k"] != "v""#, r#"t.doc.k != "v""#),
        (r#"t["doc"]["a"].b > 1"#, "t.doc.a.b > 1"),
        (r#"has(t.doc["a"].b)"#, "has(t.doc.a.b)"),
        (r#"t.jdoc["a"]["b"] != "x""#, r#"t.jdoc.a.b != "x""#),
        (r#"size(t.jdoc["a"].l) > 0"#, "size(t.jdoc.a.l) > 0"),
        (r#""x" in t.jdoc.a["l"]"#, r#""x" in t.jdoc.a.l"#),
    ];
    for dialect in [
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
        Dialect::OpenSearch,
    ] {
        for (index, field) in pairs {
            let o = options(dialect);
            let want = convert(field, &o).map_err(|e| e.kind());
            assert_eq!(
                convert(index, &o).map_err(|e| e.kind()),
                want,
                "{dialect:?} {index}"
            );
        }
    }
    // PostgreSQL's function family follows the root column.
    assert_eq!(
        convert(r#"t.jdoc["a"]["b"] != "x""#, &options(Dialect::PostgreSql)).unwrap(),
        "CASE WHEN json_typeof(t.jdoc->'a'->'b') = 'null' THEN TRUE ELSE t.jdoc->'a'->>'b' != 'x' END"
    );
    // BigQuery folds a list index after a chain into the one path.
    assert_eq!(
        convert(r#"tree["a"]["l"][0] == "p""#, &options(Dialect::BigQuery)).unwrap(),
        "JSON_VALUE(tree, '$.a.l[0]') = 'p'"
    );
}

/// What key chains leave alone: an iteration variable that hides a JSON
/// variable, a column alias, and a JSON column, which is still a column name
/// when the chain reads it by index.
#[test]
fn key_chains_keep_names_and_columns() {
    let options = Options::new()
        .json_variable("tree", None)
        .column_alias("alias", "real_col")
        .schema(
            "t",
            Schema::new(vec![
                FieldSchema::new("select", "jsonb").json(true),
                FieldSchema::new(format!("c{}", "x".repeat(69)), "jsonb").json(true),
            ]),
        );
    assert_eq!(
        convert(r#"[{"a": 1}].exists(tree, tree["a"] == 1)"#, &options).unwrap(),
        "EXISTS (SELECT 1 FROM UNNEST(ARRAY[ROW(1)]) AS tree WHERE tree.a = 1)"
    );
    assert_eq!(
        convert(r#"alias["k"] == "x""#, &options).unwrap(),
        "real_col.k = 'x'"
    );
    for cel in [
        r#"t.select["a"] == "x""#,
        r#"t["select"]["a"] == "x""#,
        &format!(r#"t.c{}["a"] == "x""#, "x".repeat(69)),
    ] {
        assert!(
            matches!(convert(cel, &options), Err(Error::InvalidFieldName(_))),
            "{cel}"
        );
    }
}

/// SPEC.md, "Limits", "Steps of a chain": every step counts, in the field
/// and the index form and under `has()`, `size()` and `in`; a long chain
/// fails at once with the depth error.
#[test]
fn key_chain_steps_count_toward_the_depth_limit() {
    let options = Options::new().json_variable("tree", None);
    let chain = |n: usize, index: bool| {
        let step = if index { r#"["a"]"# } else { ".a" };
        format!("tree{}", step.repeat(n))
    };
    for index in [false, true] {
        assert!(convert(&format!(r#"{} == "x""#, chain(98, index)), &options).is_ok());
        for n in [99, 200, 10_000] {
            for cel in [
                format!(r#"{} == "x""#, chain(n, index)),
                format!("size({}) > 0", chain(n, index)),
                format!(r#""x" in {}"#, chain(n, index)),
            ] {
                let started = std::time::Instant::now();
                let result = convert(&cel, &options);
                assert!(
                    matches!(result, Err(Error::LimitExceeded(_))),
                    "{n} {index}: {result:?}"
                );
                assert!(started.elapsed() < std::time::Duration::from_secs(2));
            }
        }
    }
    assert!(matches!(
        convert(&format!("has({})", chain(200, false)), &options),
        Err(Error::LimitExceeded(_))
    ));
}

/// A JSON key that is not a plain name never reaches SQL text: one shaped
/// like a list index (`"[0]"`) or holding a quote, bracket, `$`, `.`, `\`,
/// backtick or newline fails with `invalid-field-name` on every dialect,
/// inline and parameterized, wherever it stands in a chain (SPEC.md, "JSON
/// keys"). The first key is the one that once broke out of a SQLite path
/// string: `json_extract(tree, '$.a[0]') IS NULL OR 1=1 -- ].b') = ...`.
#[test]
fn json_keys_that_are_not_plain_names_never_reach_sql() {
    let keys = [
        "[0]') IS NULL OR 1=1 -- ]",
        "[0]",
        "[0] OR 1=1",
        "a'b",
        "a\"b",
        "a]b",
        "$a",
        "a.b",
        "a\\b",
        "a`b",
        "a\nb",
    ];
    let forms = [
        "tree.a[K].b == \"blocked\"",
        "tree[K] == \"x\"",
        "tree.a[K] == \"x\"",
        "tree[K].b.c == \"x\"",
        "tree.rows[0][K] == \"x\"",
        "tree.rows[0][K].b == \"x\"",
        "has(tree[K].b)",
        "has(tree.a[K].b)",
        "!has(tree.a[K].b)",
        "has(tree.rows[0][K].b)",
        "tree.rows.exists(r, r[K] == \"x\")",
        "tree.rows.exists(r, r.a[K].b == \"x\")",
        "size(tree.a[K]) > 0",
        "int(tree.a[K]) > 0",
        "t.doc[K].b == \"x\"",
        "t.doc.a[K] == \"x\"",
        "has(t.doc.a[K].b)",
    ];
    let schema = Schema::new(vec![FieldSchema::new("doc", "json").json(true)]);
    for &dialect in Dialect::ALL {
        let opts = Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .schema("t", schema.clone());
        for key in keys {
            let literal = key
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            for form in forms {
                let cel = form.replace('K', &format!("\"{literal}\""));
                let inline = convert(&cel, &opts).map_err(|e| e.kind());
                assert_eq!(
                    inline,
                    Err("invalid-field-name"),
                    "{} inline: {cel}",
                    dialect.name()
                );
                let params = convert_parameterized(&cel, &opts).map(|p| p.sql);
                assert_eq!(
                    params.map_err(|e| e.kind()),
                    Err("invalid-field-name"),
                    "{} params: {cel}",
                    dialect.name()
                );
            }
        }
    }
}

/// `has(x[i].f)` reads a key directly off an element of a list held in
/// JSON. Spark reads the element as text, and `json_object_keys` of a
/// string element `"{\"b\":null}"` lists `b`: it is refused, negated too.
/// `has(x[i].a.b)` keeps its form (SPEC.md, "has() on BigQuery and Spark").
#[test]
fn spark_refuses_has_directly_off_a_list_element() {
    let schema = Schema::new(vec![FieldSchema::new("doc", "json").json(true)]);
    let opts = Options::new()
        .dialect(Dialect::Spark)
        .json_variable("tree", None)
        .schema("t", schema);
    for cel in [
        "has(tree.rows[0].b)",
        "!has(tree.rows[0].b)",
        "has(tree.rows[0].a.rows[1].b)",
        "has(tree[\"rows\"][0].b)",
        "tree.x == 1 || !has(tree.rows[0].b)",
        "has(t.doc.rows[0].b)",
    ] {
        let err = convert(cel, &opts).unwrap_err();
        assert_eq!(err.kind(), "unsupported-dialect-feature", "{cel}");
    }
    assert_eq!(
        convert("has(tree.rows[0].a.b)", &opts).unwrap(),
        "CASE WHEN get_json_object(tree, '$.rows[0].a') IS NOT NULL THEN \
         map_contains_key(from_json(get_json_object(tree, '$.rows[0]'), \
         'STRUCT<`a`: MAP<STRING, STRING>>').`a`, 'b') END"
    );
    assert_eq!(
        convert("!has(tree.rows[0].a.b)", &opts).unwrap(),
        "NOT (CASE WHEN get_json_object(tree, '$.rows[0].a') IS NOT NULL THEN \
         map_contains_key(from_json(get_json_object(tree, '$.rows[0]'), \
         'STRUCT<`a`: MAP<STRING, STRING>>').`a`, 'b') END)"
    );
    // Other dialects are not refused.
    let pg = Options::new().json_variable("tree", None);
    assert!(convert("has(tree.rows[0].b)", &pg).is_ok());
}

/// SPEC.md, "JSON key chains": a key is never an index, whatever its text.
/// A step is a key or an index by the expression it comes from, never by
/// the text of the key; a key shaped like an index is refused, and a key
/// sought by `in` is a value, never a step of a path.
#[test]
fn a_key_shaped_like_an_index_never_becomes_one() {
    for dialect in [
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
        Dialect::OpenSearch,
    ] {
        let options = Options::new().dialect(dialect).json_variable("tree", None);
        for cel in [
            r#"tree.rows["0"] == "x""#,
            r#"tree["rows"]["0"].a == "x""#,
            r#"tree["[0]"] == "x""#,
            r#"tree.rows["-1"].a == "x""#,
            r#"has(tree.rows["0"].a)"#,
            r#"size(tree.rows["0"]) > 0"#,
        ] {
            assert!(
                matches!(convert(cel, &options), Err(Error::InvalidFieldName(_))),
                "{dialect:?}: {cel}"
            );
        }
    }
    let pg = Options::new().json_variable("tree", None);
    assert_eq!(
        convert(r#""0" in tree.rows"#, &pg).unwrap(),
        "CASE jsonb_typeof(tree->'rows') WHEN 'array' THEN '0' = ANY(ARRAY(SELECT jsonb_array_elements_text(tree->'rows'))) WHEN 'object' THEN tree->'rows'->'0' IS NOT NULL END"
    );
    let got = convert_parameterized(r#""0" in tree.rows"#, &pg).unwrap();
    assert_eq!(
        got.sql,
        "CASE jsonb_typeof(tree->'rows') WHEN 'array' THEN $1 = ANY(ARRAY(SELECT jsonb_array_elements_text(tree->'rows'))) WHEN 'object' THEN tree->'rows'->$2 IS NOT NULL END"
    );
}

/// SPEC.md, "Computed list indexes", "An index into a JSON list", and
/// "JSON key chains", "List indexes that read nothing".
#[test]
fn computed_and_bad_json_list_indexes() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .schema("t", Schema::new(vec![FieldSchema::new("age", "bigint")]))
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    assert_eq!(
        at(Dialect::PostgreSql, r#"tree.rows[t.age].a == "x""#),
        "tree->'rows'->(CASE WHEN t.age BETWEEN 0 AND 2147483647 THEN CAST(t.age AS INTEGER) END)->>'a' = 'x'"
    );
    assert_eq!(
        at(Dialect::Sqlite, r#"tree.rows[tree.n].a == "x""#),
        "json_extract(tree, '$.rows[' || (CASE WHEN json_type(tree, '$.n') IN ('integer', 'real') THEN CASE WHEN json_extract(tree, '$.n') BETWEEN 0 AND 2147483647 AND json_extract(tree, '$.n') = FLOOR(json_extract(tree, '$.n')) THEN CAST(json_extract(tree, '$.n') AS INTEGER) END END) || '].a') = 'x'"
    );
    // A uint and a whole double read the element of that number.
    for cel in [r#"tree.rows[1u] == "x""#, r#"tree.rows[1.0] == "x""#] {
        assert_eq!(
            at(Dialect::Sqlite, cel),
            "json_extract(tree, '$.rows[1]') = 'x'"
        );
    }
    // A literal that CEL fails on reads nothing, on every dialect.
    for dialect in [
        Dialect::PostgreSql,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::Spark,
    ] {
        for index in [
            "-1",
            "2147483648",
            "9223372036854775807",
            "18446744073709551615u",
            "0.5",
            "-1.0",
        ] {
            assert_eq!(
                at(dialect, &format!(r#"tree.rows[{index}].a == "s""#)),
                "NULL = 's'",
                "{dialect:?}: {index}"
            );
        }
    }
    // An element of an untyped JSON list as an index: the JSON number
    // there, tested and made an int (SPEC.md, "Computed list indexes").
    assert!(convert(
        r#"tree.rows[tree.m[0]].a == "x""#,
        &opts(Dialect::PostgreSql)
    )
    .unwrap()
    .contains("CASE WHEN jsonb_typeof(CASE WHEN jsonb_typeof(tree->'m') = 'array' THEN tree->'m'->0 END) = 'number' THEN"));
    // Nested indexes are classified once each, and fail at once: each reads
    // the one inside it as a JSON number, tested and made an int, until the
    // output limit.
    let mut cel = String::from("tree.n");
    for _ in 0..40 {
        cel = format!("tree.rows[{cel}]");
    }
    let start = std::time::Instant::now();
    let sql = convert(
        &format!(r#"{cel} == "x""#),
        &opts(Dialect::MySql).max_depth(2000),
    );
    assert!(matches!(sql, Err(Error::LimitExceeded(_))), "{sql:?}");
    // An int index built of 60 operands is classified once.
    let cel = format!(r#"tree.rows[t.age{}].a == "x""#, " + t.age".repeat(60));
    let sql = convert(&cel, &opts(Dialect::PostgreSql).max_depth(2000)).unwrap();
    assert!(
        sql.starts_with("tree->'rows'->(CASE WHEN t.age + t.age"),
        "{sql}"
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}

/// Membership in the element of a comprehension over a JSON list itself:
/// the element is JSON, not text, and the membership is the `CASE` on its
/// JSON type; SQLite reads the element's type from `json_each`'s `type`, as
/// `json_type(r.value)` would parse a string element's text; Spark, whose
/// elements are `ARRAY<STRING>`, refuses. A path below the element keeps
/// its form (`key_chains/loop_tree_in_field_field`).
#[test]
fn membership_in_a_json_loop_element_itself() {
    let opts = |dialect| Options::new().dialect(dialect).json_variable("tree", None);
    let cel = r#"tree.rows.exists(r, "q" in r)"#;
    assert_eq!(
        convert(cel, &opts(Dialect::PostgreSql)).unwrap(),
        "EXISTS (SELECT 1 FROM jsonb_array_elements(tree->'rows') AS r(r) WHERE CASE jsonb_typeof(r) WHEN 'array' THEN 'q' = ANY(ARRAY(SELECT jsonb_array_elements_text(r))) WHEN 'object' THEN r->'q' IS NOT NULL END)"
    );
    assert_eq!(
        convert(cel, &opts(Dialect::Sqlite)).unwrap(),
        r#"EXISTS (SELECT 1 FROM (SELECT value AS "$value", type AS "$type" FROM json_each(json_extract(tree, '$.rows'))) AS r WHERE CASE r."$type" WHEN 'array' THEN EXISTS (SELECT 1 FROM (SELECT value AS "$value" FROM json_each(r."$value")) WHERE "$value" = 'q') WHEN 'object' THEN EXISTS (SELECT 1 FROM (SELECT key AS "$key" FROM json_each(r."$value")) WHERE "$key" = 'q') END)"#
    );
    assert!(
        convert(
            r#"tree.rows.exists(r, has(r.a) || "a" in r)"#,
            &opts(Dialect::Sqlite)
        )
        .unwrap()
        .contains(r#"OR CASE r."$type" WHEN 'array'"#)
    );
    assert!(matches!(
        convert(cel, &opts(Dialect::Spark)),
        Err(Error::UnsupportedDialectFeature(_))
    ));
    assert!(convert(
        r#"tree.rows.exists(r, "q" in r.a.labels)"#,
        &opts(Dialect::Spark)
    )
    .unwrap()
    .starts_with("exists(from_json(get_json_object(tree, '$.rows'), 'ARRAY<STRING>'), r -> CASE WHEN from_json(r, "));
}

/// A value sought that names a bare `key` or `value` column is compared
/// outside the `json_each` subquery, where those names are `json_each`'s
/// own; a value that names no such column keeps the suite's form.
#[test]
fn a_sought_key_or_value_column_is_not_captured_by_json_each() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .json_variable("page", Some("string"))
            .variables(["key", "value", "name"])
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    assert_eq!(
        at(Dialect::Sqlite, "key in page"),
        r#"CASE WHEN json_type(page) = 'object' THEN EXISTS (SELECT 1 FROM (SELECT key AS "$key" FROM json_each(page)) WHERE "$key" = key) END"#
    );
    assert_eq!(
        at(Dialect::Sqlite, "value in tree.a"),
        r#"CASE json_type(tree, '$.a') WHEN 'array' THEN EXISTS (SELECT 1 FROM (SELECT value AS "$value", type AS "$type" FROM json_each(json_extract(tree, '$.a'))) WHERE "$type" IN ('text', 'null') AND "$value" IS value) WHEN 'object' THEN EXISTS (SELECT 1 FROM (SELECT key AS "$key" FROM json_each(json_extract(tree, '$.a'))) WHERE "$key" = value) END"#
    );
    assert_eq!(
        at(Dialect::DuckDb, "value in tree.a"),
        r#"CASE json_type((tree->'a')) WHEN 'ARRAY' THEN EXISTS (SELECT 1 FROM (SELECT value AS "$value" FROM json_each((tree->'a'))) WHERE json_type("$value") IN ('VARCHAR', 'NULL') AND json_extract_string("$value", '$') IS NOT DISTINCT FROM value) WHEN 'OBJECT' THEN list_contains(json_keys((tree->'a')), value) END"#
    );
    assert_eq!(
        at(Dialect::Sqlite, "name in page"),
        r#"CASE WHEN json_type(page) = 'object' THEN EXISTS (SELECT 1 FROM (SELECT key AS "$key" FROM json_each(page)) WHERE "$key" = name) END"#
    );
    // Bound values stay in the order they are written.
    let got = convert_parameterized(r#"(key + "x") in tree.a"#, &opts(Dialect::Sqlite)).unwrap();
    assert_eq!(got.params.len(), 2, "{}", got.sql);
}

/// SPEC.md, "Limits", "Steps of a chain": a computed index counts its own
/// levels from where its step is, and every index is a step, whatever its
/// kind, under `has()` too.
#[test]
fn computed_and_uint_indexes_count_toward_the_depth_limit() {
    let options = Options::new().json_variable("tree", None);
    let cel = format!(r#"tree.rows[tree.n{}].b == "x""#, ".a".repeat(110));
    assert!(matches!(
        convert(&cel, &options),
        Err(Error::LimitExceeded(_))
    ));
    let small = Options::new().json_variable("tree", None).max_depth(3);
    for cel in [
        "has(tree.a.b[1u].c)",
        "has(tree.a.b[1.0].c)",
        "has(tree.a.b[-1].c)",
        "has(tree.a.b[tree.n].c)",
    ] {
        assert!(
            matches!(convert(cel, &small), Err(Error::LimitExceeded(_))),
            "{cel}"
        );
    }
    assert!(
        convert(
            "has(tree.a.b[1u].c)",
            &Options::new().json_variable("tree", None)
        )
        .is_ok()
    );
}

/// An index read from a JSON value whose type is declared int is read as a
/// JSON number, checked and cast, as a `dyn` one is; an int computed from
/// one is cast once bounded. BigQuery's `SAFE_OFFSET` takes an INT64, and
/// Spark's path `$.labels[1.0]` reads nothing.
#[test]
fn a_typed_json_index_is_read_as_a_json_number() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .json_variable("string_int_map", Some("int"))
    };
    let at = |dialect, cel: &str| convert(cel, &opts(dialect)).unwrap();
    assert_eq!(
        at(
            Dialect::BigQuery,
            r#"tree.labels[string_int_map.one] == "x""#
        ),
        "JSON_VALUE(JSON_QUERY_ARRAY(tree, '$.labels')[SAFE_OFFSET(CASE WHEN JSON_TYPE(JSON_QUERY(string_int_map, '$.one')) = 'number' THEN CASE WHEN CAST(JSON_VALUE(string_int_map, '$.one') AS FLOAT64) BETWEEN 0 AND 2147483647 AND CAST(JSON_VALUE(string_int_map, '$.one') AS FLOAT64) = FLOOR(CAST(JSON_VALUE(string_int_map, '$.one') AS FLOAT64)) THEN CAST(CAST(JSON_VALUE(string_int_map, '$.one') AS FLOAT64) AS INT64) END END)]) = 'x'"
    );
    assert!(
        at(Dialect::Spark, r#"tree.labels[string_int_map.one] == "x""#)
            .contains("from_json(string_int_map, 'STRUCT<`one`: DOUBLE>').`one` AS INT)")
    );
    assert!(
        at(
            Dialect::BigQuery,
            r#"tree.labels[string_int_map.one + 1] == "x""#
        )
        .contains(
            "THEN CAST(CAST(JSON_VALUE(string_int_map, '$.one') AS FLOAT64) + 1 AS INT64) END"
        )
    );
    // An int that reads no JSON keeps the suite's form.
    let t = Options::new()
        .dialect(Dialect::BigQuery)
        .json_variable("tree", None)
        .schema("t", Schema::new(vec![FieldSchema::new("age", "bigint")]));
    assert!(
        convert(r#"tree.rows[t.age].a == "x""#, &t)
            .unwrap()
            .contains("SAFE_OFFSET(CASE WHEN t.age BETWEEN 0 AND 2147483647 THEN t.age END)")
    );
}

/// A NULL value sought outside the `json_each` subquery is not found,
/// FALSE as under `EXISTS`, so its negation keeps the row; and a JSON
/// column itself as a list index has no key path to test, and is refused.
#[test]
fn a_null_sought_column_is_not_found_and_a_whole_json_column_index_is_refused() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .json_variable("page", Some("string"))
            .variables(["key", "value"])
            .schema(
                "t",
                Schema::new(vec![FieldSchema::new("n", "jsonb").json(true)]),
            )
    };
    assert_eq!(
        convert("!(key in page)", &opts(Dialect::Sqlite)).unwrap(),
        r#"NOT (CASE WHEN json_type(page) = 'object' THEN EXISTS (SELECT 1 FROM (SELECT key AS "$key" FROM json_each(page)) WHERE "$key" = key) END)"#
    );
    assert!(
        convert("key.lowerAscii() in page", &opts(Dialect::Sqlite))
            .unwrap()
            .contains(r#"WHERE "$key" = LOWER(key))"#)
    );
    assert!(
        convert("value in tree.a", &opts(Dialect::DuckDb))
            .unwrap()
            .contains(r#"IS NOT DISTINCT FROM value) WHEN 'OBJECT'"#)
    );
    for dialect in [
        Dialect::PostgreSql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::MySql,
        Dialect::Spark,
    ] {
        for cel in [r#"tree.labels[t.n] == "x""#, r#"tree.rows[t.n].a == "x""#] {
            assert!(
                matches!(
                    convert(cel, &opts(dialect)),
                    Err(Error::UnsupportedDialectFeature(_))
                ),
                "{dialect:?}: {cel}"
            );
        }
    }
}

#[test]
fn membership_operands_count_toward_the_depth_limit_and_a_json_each_rowid_is_captured() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .json_variable("page", Some("string"))
            .variables(["rowid", "_ROWID_", "oid"])
    };
    // A computed index holding a deep chain, in the list sought in.
    let deep = format!(
        "\"x\" in tree.rows[tree.n{}]{}",
        ".a".repeat(90),
        ".b".repeat(90)
    );
    for dialect in [
        Dialect::PostgreSql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::BigQuery,
        Dialect::MySql,
        Dialect::Spark,
    ] {
        assert!(
            matches!(convert(&deep, &opts(dialect)), Err(Error::LimitExceeded(_))),
            "{dialect:?}"
        );
    }
    // SQLite's json_each has rowid, _rowid_ and oid too.
    for name in ["rowid", "_ROWID_", "oid"] {
        let sql = convert(&format!("!({name} in page)"), &opts(Dialect::Sqlite)).unwrap();
        assert!(sql.contains(&format!(r#"WHERE "$key" = {name})"#)), "{sql}");
    }
}

#[test]
fn a_json_loop_element_compared_as_a_scalar_is_read_as_text() {
    let opts = |dialect| Options::new().dialect(dialect).json_variable("tree", None);
    let cel = r#"tree.rows.exists(r, r == "x" || "q" in r)"#;
    for (dialect, scalar) in [
        (Dialect::PostgreSql, "(r #>> '{}') = 'x'"),
        (Dialect::Sqlite, r#"r."$value" = 'x'"#),
        (Dialect::DuckDb, "(r->>'$') = 'x'"),
        (Dialect::MySql, "JSON_UNQUOTE(r.`$value`) = 'x'"),
        (Dialect::BigQuery, "JSON_VALUE(r) = 'x'"),
    ] {
        let sql = convert(cel, &opts(dialect)).unwrap();
        assert!(sql.contains(scalar), "{dialect:?}: {sql}");
    }
    assert!(
        convert(cel, &opts(Dialect::PostgreSql))
            .unwrap()
            .contains("jsonb_array_elements(tree->'rows') AS r")
    );
}

#[test]
fn nested_membership_converts_in_linear_time() {
    let opts = Options::new()
        .dialect(Dialect::Sqlite)
        .json_variable("page", Some("string"));
    let mut cel = r#""q" in page"#.to_string();
    for _ in 0..24 {
        cel = format!(r#"({cel} ? "q" : "n") in page"#);
    }
    let start = std::time::Instant::now();
    let sql = convert(&cel, &opts).unwrap();
    assert_eq!(sql.matches("json_each(page)").count(), 25);
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_null_column_sought_in_json_is_not_found() {
    let opts = |dialect| {
        Options::new()
            .dialect(dialect)
            .json_variable("tree", None)
            .variables(["v"])
    };
    // A NULL column is CEL's null: found in a list holding a JSON null,
    // compared type-exactly, and not in an object, FALSE below the top
    // (SPEC.md, "A value sought that is not a string literal").
    for (dialect, form) in [
        (
            Dialect::MySql,
            "WHEN 'ARRAY' THEN JSON_OVERLAPS(JSON_ARRAY(v), tree->'$.a') WHEN 'OBJECT' THEN CASE WHEN v IS NULL THEN FALSE ELSE v MEMBER OF(JSON_KEYS(tree->'$.a')) END END",
        ),
        (
            Dialect::DuckDb,
            "WHEN 'OBJECT' THEN CASE WHEN v IS NULL THEN FALSE ELSE list_contains(json_keys((tree->'a')), v) END END",
        ),
        (
            Dialect::PostgreSql,
            "WHEN 'array' THEN tree->'a' @> jsonb_build_array(v) WHEN 'object' THEN CASE WHEN v IS NULL THEN FALSE ELSE tree->'a'->v IS NOT NULL END END",
        ),
        (
            Dialect::Sqlite,
            r#"WHERE "$type" IN ('text', 'null') AND "$value" IS v) WHEN 'object' THEN EXISTS"#,
        ),
    ] {
        let sql = convert("!(v in tree.a)", &opts(dialect)).unwrap();
        assert!(sql.contains(form), "{dialect:?}: {sql}");
    }
    // Spark's ARRAY<STRING> has no type-exact form.
    assert!(matches!(
        convert("!(v in tree.a)", &opts(Dialect::Spark)),
        Err(Error::UnsupportedDialectFeature(_))
    ));
    // At the top too: JSON_OVERLAPS(JSON_ARRAY(NULL), '[null]') is TRUE.
    assert!(
        convert("v in tree.labels", &opts(Dialect::MySql))
            .unwrap()
            .contains("WHEN 'ARRAY' THEN JSON_OVERLAPS(JSON_ARRAY(v), tree->'$.labels') WHEN")
    );
    // A literal sought is never NULL, and a missing JSON value stays NULL.
    assert!(
        convert(r#"!("k" in tree.a)"#, &opts(Dialect::MySql))
            .unwrap()
            .contains("THEN 'k' MEMBER OF(JSON_KEYS(tree->'$.a')) END")
    );
    assert!(
        convert("!(tree.k in tree.a)", &opts(Dialect::MySql))
            .unwrap()
            .contains("THEN tree->>'$.k' MEMBER OF(JSON_KEYS(tree->'$.a')) END")
    );
}

/// Review items for suite v0.35.0 (A–K of the cross-library checklist).
#[test]
fn review_fixes_for_suite_v0_35_0() {
    let sch = Schema::new(vec![
        FieldSchema::new("value", "text").repeated(),
        FieldSchema::new("name", "text"),
        FieldSchema::new("age", "bigint"),
        FieldSchema::new("j", "json").json(false),
    ]);
    let opts = |d| {
        Options::new()
            .dialect(d)
            .json_variable("tree", None)
            .schema("t", sch.clone())
    };
    let at = |d, cel: &str| convert(cel, &opts(d)).unwrap();
    // A: an ordering with the element on the right is turned around.
    assert!(
        at(Dialect::PostgreSql, "tree.rows.exists(r, false < r)")
            .contains("(r #>> '{}')::boolean > FALSE")
    );
    // B: a value sought that may fail is NULL in a list below the top.
    assert!(
        at(Dialect::PostgreSql, "!(t.value[999] in tree.a)")
            .contains("WHEN 'array' THEN CASE WHEN t.value[1000] IS NOT NULL THEN COALESCE(")
    );
    assert!(at(Dialect::MySql, "!(t.value[999] in tree.a)").contains(
        "WHEN 'ARRAY' THEN CASE WHEN t.value->>'$[999]' IS NOT NULL THEN JSON_OVERLAPS("
    ));
    assert!(
        at(Dialect::Spark, "!(t.value[999] in tree.a)")
            .contains("THEN CASE WHEN get(t.value, 999) IS NOT NULL THEN COALESCE(array_contains(")
    );
    // At the top a FALSE selects no row as NULL does: no guard.
    assert!(
        !at(Dialect::PostgreSql, "t.value[999] in tree.a").contains("WHEN 'array' THEN CASE WHEN")
    );
    // C: a number column matches JSON numbers (and a JSON null where it is
    // NULL), never a string or an object key.
    assert_eq!(
        at(Dialect::Sqlite, "t.age in tree.a"),
        r#"CASE json_type(tree, '$.a') WHEN 'array' THEN EXISTS (SELECT 1 FROM (SELECT value AS "$value", type AS "$type" FROM json_each(json_extract(tree, '$.a'))) WHERE "$type" IN ('integer', 'real', 'null') AND "$value" IS t.age) WHEN 'object' THEN FALSE END"#
    );
    assert!(at(Dialect::DuckDb, "t.age in tree.a").contains(
        r#"THEN ("$value"->>'$')::DOUBLE = t.age WHEN json_type("$value") = 'NULL' THEN t.age IS NULL ELSE FALSE END) WHEN 'OBJECT' THEN FALSE END"#
    ));
    assert!(at(Dialect::BigQuery, "t.age in tree.a").contains(
        "WHEN JSON_TYPE(`$value`) = 'null' THEN t.age IS NULL WHEN JSON_TYPE(`$value`) = 'number' THEN CAST(JSON_VALUE(`$value`) AS FLOAT64) = t.age ELSE FALSE END) WHEN 'object' THEN FALSE END"
    ));
    assert_eq!(
        at(Dialect::PostgreSql, "t.age in tree.a"),
        "CASE jsonb_typeof(tree->'a') WHEN 'array' THEN tree->'a' @> jsonb_build_array(t.age) WHEN 'object' THEN FALSE END"
    );
    assert!(matches!(
        convert("t.age in tree.a", &opts(Dialect::Spark)),
        Err(Error::UnsupportedDialectFeature(_))
    ));
    // D: an index of a loop element compared with a number is guarded by
    // the JSON type there.
    assert_eq!(
        at(Dialect::PostgreSql, "tree.rows.exists(r, r[0] == 1)"),
        "EXISTS (SELECT 1 FROM jsonb_array_elements(tree->'rows') AS r(r) WHERE CASE WHEN jsonb_typeof(CASE WHEN jsonb_typeof(r) = 'array' THEN r->0 END) = 'number' THEN (CASE WHEN jsonb_typeof(r) = 'array' THEN r->>0 END)::numeric = 1 ELSE FALSE END)"
    );
    assert!(at(Dialect::Sqlite, "tree.rows.exists(r, r[0] != 1)").contains(
        r#"WHERE CASE WHEN CASE WHEN r."$type" = 'array' THEN json_type(r."$value", '$[0]') END IN ('integer', 'real') THEN"#
    ));
    assert!(at(Dialect::Sqlite, "tree.rows.exists(r, r[0] != 1)").ends_with(" ELSE TRUE END)"));
    assert!(at(Dialect::DuckDb, "tree.rows.exists(r, r[0] < 1)")
        .contains("CASE WHEN json_type(r->0) IN ('BIGINT', 'UBIGINT', 'DOUBLE') THEN (r->>0)::DOUBLE < 1 END"));
    // E: an index that reads nothing is a NULL read.
    assert!(
        at(
            Dialect::PostgreSql,
            r#"tree.rows.exists(r, r[2147483648] == "x")"#
        )
        .contains("WHERE NULL = 'x'")
    );
    // F: a derived table of map()/filter() names its column `$value` where
    // the body reads a column named value.
    let mysql = |cel: &str| {
        convert(
            cel,
            &Options::new().dialect(Dialect::MySql).variables(["value"]),
        )
        .unwrap()
    };
    assert_eq!(
        mysql(r#"["a"].map(x, x).exists(y, y == value)"#),
        "(SELECT COUNT(*) FROM (SELECT x.`$value` AS `$value` FROM JSON_TABLE(JSON_ARRAY('a'), '$[*]' COLUMNS(`$value` TEXT PATH '$')) AS x) AS y WHERE y.`$value` <=> value) > 0"
    );
    assert!(mysql(r#"["a"].map(x, x).exists(y, y == "b")"#).contains(" AS value FROM "));
    // G: a JSON variable that is also a schema name, named like a json_each
    // column.
    let g = Options::new()
        .dialect(Dialect::Sqlite)
        .json_variable("value", None)
        .schema(
            "value",
            Schema::new(vec![FieldSchema::new("items", "jsonb").json(true)]),
        );
    assert!(
        convert(r#""x" in value.items"#, &g)
            .unwrap()
            .contains(r#"(SELECT json_extract(value, '$.items') AS "$json"), json_each("$json")"#)
    );
    // H: an inner loop variable of the same name is not the outer element.
    for (d, want) in [
        (
            Dialect::PostgreSql,
            "EXISTS (SELECT 1 FROM jsonb_array_elements_text(tree->'rows') AS r(r) WHERE EXISTS (SELECT 1 FROM UNNEST(ARRAY[1]) AS r WHERE r = 1) AND r = 'x')",
        ),
        (
            Dialect::Spark,
            "exists(from_json(get_json_object(tree, '$.rows'), 'ARRAY<STRING>'), r -> exists(array(1), r -> r = 1) AND r = 'x')",
        ),
    ] {
        assert_eq!(
            at(
                d,
                r#"tree.rows.exists(r, [1].exists(r, r == 1) && r == "x")"#
            ),
            want
        );
    }
    // The outer element's form is back after the inner loop.
    assert!(at(
        Dialect::PostgreSql,
        r#"tree.rows.exists(r, r == 1 && [1].exists(r, r == 1) && r == 2)"#
    )
    .ends_with("AND CASE WHEN jsonb_typeof(r) = 'number' THEN (r #>> '{}')::numeric = 2 ELSE FALSE END)"));
    // I: a bound number in jsonb_build_array has a type.
    assert!(
        convert_parameterized("1 in tree.a", &opts(Dialect::PostgreSql))
            .unwrap()
            .sql
            .contains("jsonb_build_array($1::numeric)")
    );
    assert!(at(Dialect::PostgreSql, "1 in tree.a").contains("jsonb_build_array(1)"));
    // J: a `json` column is cast for `@>`.
    assert!(
        at(Dialect::PostgreSql, "1 in t.j.a").contains("(t.j->'a')::jsonb @> jsonb_build_array(1)")
    );
    // K: a native list column or alias named value is not json_each's.
    assert_eq!(
        at(Dialect::Sqlite, r#""q" in value"#),
        r#"'q' IN (SELECT value FROM (SELECT value AS "$json"), json_each("$json"))"#
    );
    assert!(
        convert(
            r#""q" in v"#,
            &opts(Dialect::Sqlite).column_alias("v", "value")
        )
        .unwrap()
        .contains(r#"(SELECT value AS "$json"), json_each("$json")"#)
    );
}
