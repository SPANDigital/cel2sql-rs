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
        "page ? 'title'"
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
