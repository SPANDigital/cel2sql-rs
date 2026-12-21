//! The runner's own rules, checked on a suite small enough to read.

use std::path::{Path, PathBuf};

use crate::suite::{self, Outcome, Suite};

const CASES: &str = r#"
- id: t/eq
  cel: name == "a"
  env: default
  sql: {postgresql: "name = 'a'", mysql: "name = 'a'"}
  params:
    sql: {postgresql: "name = $1"}
    values: [{string: a}]
  unsupported: {sqlite: not here}
  rows: {dataset: people, ids: [1]}
- id: t/wrong
  cel: name == "a"
  env: default
  sql: {postgresql: "name = 'WRONG'"}
- id: t/typed
  cel: name == 1
  env: typed
  error: {kind: compile-error, dialects: [postgresql]}
- id: t/errors
  cel: name.matches("a+")
  env: default
  error: {kind: unsupported-dialect-feature, dialects: [postgresql]}
- id: t/kind
  cel: name.indexOf("o", -1) == 1
  env: default
  error: {kind: invalid-arguments, dialects: [postgresql]}
- id: t/other_kind
  cel: name.indexOf("o", -1) == 1
  env: default
  error: {kind: invalid-regex, dialects: [postgresql]}
- id: t/parse
  cel: name ==
  env: default
  error: {dialects: [postgresql]}
- id: t/parse_kind
  cel: name ==
  env: default
  error: {kind: invalid-arguments, dialects: [postgresql]}
- id: t/values
  cel: name == "a"
  env: default
  params:
    sql: {postgresql: "name = $1"}
    values: [{int: 1}]
- id: t/unexecuted
  cel: name == "a"
  env: default
  sql: {postgresql: "name = 'a'"}
  unexecuted: not a condition
"#;

fn tiny_suite(name: &str, gaps: &str) -> Suite {
    let dir: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("cases")).unwrap();
    std::fs::create_dir_all(dir.join("fixtures")).unwrap();
    std::fs::write(dir.join("cases/t.yaml"), CASES).unwrap();
    std::fs::write(
        dir.join("environments.yaml"),
        "default:\n  dataset: people\n  variables: {name: string}\n\
         typed:\n  requires: [type-check]\n  variables: {name: string}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("fixtures/datasets.yaml"),
        "people:\n  columns: {id: int, name: string}\n",
    )
    .unwrap();
    std::fs::write(dir.join("VERSION"), "test\n").unwrap();
    std::fs::write(dir.join("gaps.yaml"), gaps).unwrap();
    suite::load_suite(&dir)
}

fn outcome(suite: &Suite, id: &str, dialect: &str) -> (Outcome, String) {
    let case = suite.cases.iter().find(|c| c.id == id).unwrap();
    let unit = suite::run_unit(suite, case, dialect);
    suite::finish(suite, case, dialect, &unit)
}

/// Returns the rules that do not hold.
pub fn check() -> Vec<String> {
    let mut problems = Vec::new();
    let mut expect = |what: &str, ok: bool| {
        if !ok {
            problems.push(format!("runner rule: {what}"));
        }
    };

    let s = tiny_suite("rules", "[]\n");
    let unit = |id: &str, d: &str| {
        let case = s.cases.iter().find(|c| c.id == id).unwrap();
        suite::run_unit(&s, case, d)
    };
    expect(
        "a matching case passes",
        unit("t/eq", "postgresql").failures.is_empty(),
    );
    expect(
        "rows apply to an engine listed under sql",
        unit("t/eq", "postgresql").rows_applies,
    );
    expect(
        "an unimplemented dialect is skipped",
        unit("t/eq", "oracle").skip == "dialect not implemented",
    );
    expect(
        "a different text fails",
        unit("t/wrong", "postgresql").failures[0].contains("text differs"),
    );
    expect(
        "a missing capability is skipped",
        unit("t/typed", "postgresql").skip == "missing capability: type-check",
    );
    expect(
        "a conversion that succeeds fails an error case",
        unit("t/errors", "postgresql").failures[0].contains("succeeded, want failure"),
    );
    expect(
        "the error kind matches",
        unit("t/kind", "postgresql").failures.is_empty(),
    );
    expect(
        "another error kind fails",
        unit("t/other_kind", "postgresql").failures[0].contains("not kind invalid-regex"),
    );
    expect(
        "a parse failure satisfies an absent kind",
        unit("t/parse", "postgresql").failures.is_empty(),
    );
    expect(
        "a parse failure satisfies no kind but compile-error",
        unit("t/parse_kind", "postgresql").failures[0].contains("failed to parse"),
    );
    expect(
        "parameter values are compared by type",
        unit("t/values", "postgresql").failures[0].contains("values differ"),
    );
    expect(
        "an unexecuted case has no rows check",
        !unit("t/unexecuted", "postgresql").rows_applies,
    );

    let s = tiny_suite(
        "gap-rules",
        "- {id: t/wrong, reason: known}\n\
         - {id: t/values, dialects: [postgresql], reason: known}\n\
         - {id: t/unexecuted, reason: stale}\n\
         - {id: t/eq, dialects: [postgresql], reason: rows only}\n",
    );
    expect(
        "a listed failure is expected",
        outcome(&s, "t/wrong", "postgresql").0 == Outcome::ExpectedFail,
    );
    expect(
        "a listed failure on a dialect is expected",
        outcome(&s, "t/values", "postgresql").0 == Outcome::ExpectedFail,
    );
    expect(
        "a listed pass is a stale gap",
        outcome(&s, "t/unexecuted", "postgresql")
            .1
            .starts_with("stale gap"),
    );
    expect(
        "a listed pass whose rows check did not run is skipped",
        outcome(&s, "t/eq", "postgresql").0 == Outcome::Skipped,
    );
    expect(
        "an unlisted failure fails",
        outcome(&s, "t/errors", "postgresql").0 == Outcome::Failed,
    );
    expect(
        "an unlisted pass passes",
        outcome(&s, "t/parse", "postgresql").0 == Outcome::Passed,
    );

    // The rows check, on an engine that answers every query with `ids`.
    struct Fixed(Vec<i64>, Vec<String>);
    impl suite::Engine for Fixed {
        fn query_ids(
            &mut self,
            query: &str,
            params: Option<&[cel2sql::Value]>,
        ) -> Result<Vec<i64>, String> {
            self.1
                .push(format!("{query} {}", params.map_or(0, <[_]>::len)));
            Ok(self.0.clone())
        }
    }
    let rows_outcome = |s: &Suite, ids: Vec<i64>| {
        let case = s.cases.iter().find(|c| c.id == "t/eq").unwrap();
        let mut engine = Fixed(ids, Vec::new());
        let unit = suite::run_unit_on(s, case, "postgresql", Some(&mut engine));
        (suite::finish(s, case, "postgresql", &unit).0, engine.1)
    };
    let s = tiny_suite("rows-rules", "[]\n");
    let (got, queries) = rows_outcome(&s, vec![1]);
    expect("the right ids pass", got == Outcome::Passed);
    expect(
        "rows run the inline and the parameterized SQL",
        queries
            == [
                "SELECT id FROM people WHERE name = 'a' 0",
                "SELECT id FROM people WHERE name = $1 1",
            ],
    );
    expect(
        "other ids fail",
        rows_outcome(&s, vec![1, 2]).0 == Outcome::Failed,
    );
    let s = tiny_suite(
        "rows-gap-rules",
        "- {id: t/eq, dialects: [postgresql], reason: rows}\n",
    );
    expect(
        "a listed rows failure is expected",
        rows_outcome(&s, vec![2]).0 == Outcome::ExpectedFail,
    );
    expect(
        "a listed unit whose rows pass is a stale gap",
        rows_outcome(&s, vec![1]).0 == Outcome::Failed,
    );
    expect(
        "OpenSearch aliases the index to its own name",
        suite::rows_query("opensearch", "product", "x = 1")
            == "SELECT id FROM product AS product WHERE x = 1",
    );

    let s = tiny_suite(
        "gap-file-rules",
        "- {id: t/nope, reason: r}\n\
         - {id: t/eq, dialects: [oracle], reason: r}\n\
         - {id: t/eq, dialects: [sqlite], reason: r}\n\
         - {id: t/typed, reason: r}\n\
         - {id: t/values, reason: \"\"}\n\
         - {id: t/values, dialects: [postgresql], reason: r}\n",
    );
    let found = suite::check_gaps_file(&s).join("\n");
    for want in [
        "\"t/nope\" is not a case in the suite",
        "unknown dialect \"oracle\"",
        "t/eq on sqlite, but the case is not run there",
        "\"t/typed\" (dialects []) matches no asserted case and dialect",
        "\"t/values\" has no reason",
        "t/values on postgresql is listed more than once",
    ] {
        expect(
            &format!("gaps.yaml check reports {want:?}"),
            found.contains(want),
        );
    }

    expect(
        "integers compare as int, doubles as double",
        suite::describe_got(&cel2sql::Value::Int(1))
            == suite::describe_want("int", &serde_norway::Value::from(1))
            && suite::describe_got(&cel2sql::Value::Double(1.0))
                == suite::describe_want("double", &serde_norway::Value::from(1))
            && suite::describe_got(&cel2sql::Value::Int(1))
                != suite::describe_want("double", &serde_norway::Value::from(1)),
    );
    expect(
        "bytes compare as lower-case hex",
        suite::describe_got(&cel2sql::Value::Bytes(vec![1, 255]))
            == suite::describe_want("bytes_hex", &serde_norway::Value::from("01FF")),
    );
    problems
}
