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
        r"size(split(name, '\\.')) = 2"
    );
    assert_eq!(
        convert(r#"name.split("a|b", 2)[0] == "x""#, &spark).unwrap(),
        r"split(name, 'a\\|b', 2)[0] = 'x'"
    );
    let bound = convert_parameterized(r#"name.split("$(x)").size() == 2"#, &spark).unwrap();
    assert_eq!(bound.sql, "size(split(name, ?)) = ?");
    assert_eq!(bound.params[0], Value::String(r"\$\(x\)".into()));
    // A delimiter that is not a literal cannot be escaped.
    let err = convert("name.split(name).size() == 2", &spark).unwrap_err();
    assert!(matches!(err, Error::UnsupportedDialectFeature(_)), "{err}");
    // A plain delimiter is written as it is.
    assert_eq!(
        convert(r#"name.split(" ").size() == 3"#, &spark).unwrap(),
        "size(split(name, ' ')) = 3"
    );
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
    // A whole second keeps datetime(); so does a fraction of zeros.
    for text in ["2024-01-01T10:00:00Z", "2024-01-01T10:00:00.000Z"] {
        assert_eq!(
            convert(
                &format!(r#"timestamp("{text}") < timestamp("{text}")"#),
                &sqlite
            )
            .unwrap(),
            format!("datetime('{text}') < datetime('{text}')")
        );
    }
    // SQLite keeps milliseconds only.
    let err = convert(r#"timestamp("2024-01-01T10:00:00.0005Z") == x"#, &sqlite).unwrap_err();
    assert!(matches!(err, Error::UnsupportedDialectFeature(_)), "{err}");
}

#[test]
fn sqlite_arithmetic_on_a_timestamp_literal_keeps_its_fraction() {
    const F: &str = "'%Y-%m-%d %H:%M:%f'";
    let sqlite = Options::new().dialect(Dialect::Sqlite).schema(
        "people",
        Schema::new(vec![
            FieldSchema::new("name", "text"),
            FieldSchema::new("age", "int"),
            FieldSchema::new("created_at", "timestamp"),
        ]),
    );
    let cases: &[(&str, String)] = &[
        // datetime() would drop the fraction of the literal.
        (
            r#"timestamp("2024-03-08T15:25:07.500Z") + duration("1s") == timestamp("2024-03-08T15:25:08.500Z")"#,
            format!(
                "strftime({F}, strftime({F}, '2024-03-08T15:25:07.500Z'), '+1 seconds') = strftime({F}, '2024-03-08T15:25:08.500Z')"
            ),
        ),
        (
            r#"created_at < timestamp("2024-01-01T00:19:59.600Z") - duration("1h") - duration("-1h")"#,
            format!(
                "created_at < strftime({F}, strftime({F}, strftime({F}, '2024-01-01T00:19:59.600Z'), '-1 hours'), '+1 hours')"
            ),
        ),
        (
            r#"created_at < timestamp("2023-12-31T00:20:00.600Z") + interval(1, DAY)"#,
            format!(
                "created_at < strftime({F}, strftime({F}, '2023-12-31T00:20:00.600Z'), '+'||1||' days')"
            ),
        ),
        (
            r#"created_at < timestamp("2023-12-31T00:20:00.600Z") - interval(1, DAY)"#,
            format!(
                "created_at < strftime({F}, strftime({F}, '2023-12-31T00:20:00.600Z'), '-'||1||' days')"
            ),
        ),
        // A duration of milliseconds ('+0.5 seconds') or an interval whose
        // quantity may have a fraction can land on a whole second, which
        // strftime writes as .000: it is taken off, so the sum equals a
        // whole-second literal, datetime(s).
        (
            r#"timestamp("2024-03-08T15:25:07.500Z") + duration("500ms") == timestamp("2024-03-08T15:25:08Z")"#,
            format!(
                "replace(strftime({F}, strftime({F}, '2024-03-08T15:25:07.500Z'), '+0.5 seconds'), '.000', '') = datetime('2024-03-08T15:25:08Z')"
            ),
        ),
        (
            r#"timestamp("2024-03-08T15:25:07.500Z") + duration("500ms") + duration("1s") > created_at"#,
            format!(
                "replace(strftime({F}, replace(strftime({F}, strftime({F}, '2024-03-08T15:25:07.500Z'), '+0.5 seconds'), '.000', ''), '+1 seconds'), '.000', '') > created_at"
            ),
        ),
        (
            r#"timestamp("2024-03-08T15:25:07.500Z") - interval(age, SECOND) > created_at"#,
            format!(
                "replace(strftime({F}, strftime({F}, '2024-03-08T15:25:07.500Z'), -(age)||' seconds'), '.000', '') > created_at"
            ),
        ),
        // Arithmetic on anything else keeps datetime() (SPEC.md, "Intervals").
        (
            r#"created_at + duration("1s") < timestamp("2024-01-01T00:20:00.600Z")"#,
            format!(
                "datetime(created_at, '+1 seconds') < strftime({F}, '2024-01-01T00:20:00.600Z')"
            ),
        ),
        (
            r#"timestamp("2024-01-01T00:20:00Z") + duration("1s") > created_at"#,
            "datetime(datetime('2024-01-01T00:20:00Z'), '+1 seconds') > created_at".to_string(),
        ),
        (
            r#"timestamp(name) + duration("1s") > created_at"#,
            "datetime(datetime(name), '+1 seconds') > created_at".to_string(),
        ),
    ];
    for (cel, want) in cases {
        assert_eq!(&convert(cel, &sqlite).unwrap(), want, "{cel}");
    }
    let bound = convert_parameterized(
        r#"timestamp("2024-03-08T15:25:07.500Z") + duration("1s") == timestamp("2024-03-08T15:25:08.500Z")"#,
        &sqlite,
    )
    .unwrap();
    assert_eq!(
        bound.sql,
        format!("strftime({F}, strftime({F}, ?), '+1 seconds') = strftime({F}, ?)")
    );
    assert_eq!(
        bound.params,
        vec![
            Value::String("2024-03-08T15:25:07.500Z".into()),
            Value::String("2024-03-08T15:25:08.500Z".into()),
        ]
    );
    // A bound interval quantity may have a fraction.
    let bound = convert_parameterized(
        r#"created_at < timestamp("2023-12-31T00:20:00.600Z") + interval(1, DAY)"#,
        &sqlite,
    )
    .unwrap();
    assert_eq!(
        bound.sql,
        format!("created_at < replace(strftime({F}, strftime({F}, ?), (?)||' days'), '.000', '')")
    );
    assert_eq!(
        bound.params,
        vec![
            Value::String("2023-12-31T00:20:00.600Z".into()),
            Value::Int(1),
        ]
    );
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
        "array_contains(json_object_keys(get_json_object(t.doc, '$.a.b')), 'c')"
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
    // Not a literal: the form cannot depend on the value.
    assert_eq!(
        convert("timestamp(name) > created_at", &mysql).unwrap(),
        "CAST(name AS DATETIME) > created_at"
    );
}
