//! Deeply nested input, on a thread with a 2 MB stack (the default for a
//! spawned thread): with the default options every expression converts or
//! is refused with `limit-exceeded`, and never overflows the stack.

use cel2sql::{Dialect, Error, Options, convert, convert_parameterized};

const DIALECTS: [Dialect; 7] = [
    Dialect::PostgreSql,
    Dialect::MySql,
    Dialect::Sqlite,
    Dialect::DuckDb,
    Dialect::BigQuery,
    Dialect::Spark,
    Dialect::OpenSearch,
];

const DEPTHS: [usize; 16] = [
    1, 5, 10, 15, 20, 30, 50, 75, 99, 100, 101, 149, 150, 151, 300, 1000,
];

/// Runs `f` on a thread with a 2 MB stack.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

/// Converts each expression `shape` gives, at every depth, inline and
/// parameterized on every dialect: each converts, fails with
/// `limit-exceeded`, or fails as unsupported where a dialect has no form for
/// it. With the depth limit raised as far as it goes, the same holds, and
/// the converter's own recursion stays within the stack. Returns the depths
/// that converted on PostgreSQL with the default options.
fn converts_or_hits_the_limit(name: &'static str, shape: fn(usize) -> String) -> Vec<usize> {
    let mut converted = Vec::new();
    for depth in DEPTHS {
        let cel = shape(depth);
        for dialect in DIALECTS {
            let options = Options::new().dialect(dialect);
            let raised = options.clone().max_depth(usize::MAX);
            let results = [
                (true, convert(&cel, &options)),
                (true, convert_parameterized(&cel, &options).map(|c| c.sql)),
                (false, convert(&cel, &raised)),
                (false, convert_parameterized(&cel, &raised).map(|c| c.sql)),
            ];
            for (default, result) in results {
                match result {
                    Ok(_) if default && dialect == Dialect::PostgreSql => converted.push(depth),
                    Ok(_)
                    | Err(Error::LimitExceeded(_))
                    | Err(Error::UnsupportedDialectFeature(_))
                    | Err(Error::UnsupportedExpression(_)) => {}
                    Err(e) => panic!("{name} at depth {depth} on {dialect:?}: {e}"),
                }
            }
        }
    }
    converted.dedup();
    converted
}

fn check(name: &'static str, shape: fn(usize) -> String, converts_at: usize) {
    on_small_stack(move || {
        let converted = converts_or_hits_the_limit(name, shape);
        assert!(
            converted.contains(&converts_at),
            "{name}: converted at {converted:?}, not at {converts_at}"
        );
        assert!(
            !converted.contains(&1000),
            "{name}: converted at depth 1000"
        );
    });
}

#[test]
fn deep_list_conditionals() {
    check(
        "list conditionals",
        |n| {
            let list = (0..n).fold("[1]".to_string(), |x, i| format!("(c{i} ? {x} : [2])"));
            format!("size({list}) > 0")
        },
        50,
    );
    check(
        "list conditionals in list literals",
        |n| {
            let list = (0..n).fold("[1]".to_string(), |x, i| format!("[c{i} ? {x} : [2]]"));
            format!("size({list}) > 0")
        },
        30,
    );
}

#[test]
fn deep_concatenations() {
    check(
        "list concatenations",
        |n| {
            let list = (0..n).fold("[1]".to_string(), |x, i| {
                format!("(c{i} ? {x} : [2]) + l{i}")
            });
            format!("size({list}) > 0")
        },
        20,
    );
    check(
        "membership in list concatenations",
        |n| {
            let list = (0..n).fold("string_list".to_string(), |x, i| {
                format!("(c{i} ? {x} : l{i}) + m{i}")
            });
            format!(r#""a" in {list}"#)
        },
        30,
    );
    check(
        "string concatenations",
        |n| {
            let s = (0..n).fold("name".to_string(), |x, i| {
                format!(r#"(c{i} ? {x} : "x") + "y""#)
            });
            format!(r#"{s} == "z""#)
        },
        30,
    );
}

#[test]
fn deep_comprehensions() {
    check(
        "nested exists",
        |n| {
            (1..n).fold("x0 > 0".to_string(), |x, i| {
                format!("l{i}.exists(x{i}, {x})")
            })
        },
        1,
    );
    check(
        "chained map",
        |n| format!("size(l{}) > 0", ".map(x, x + 1)".repeat(n)),
        1,
    );
    check(
        "exists over nested conditionals",
        |n| {
            let list = (0..n).fold("[1]".to_string(), |x, i| format!("(c{i} ? {x} : [2])"));
            format!("l.exists(x, x in {list})")
        },
        50,
    );
}

#[test]
fn deep_parentheses_and_arithmetic() {
    check(
        "parentheses",
        |n| format!("{}a{} > 0", "(".repeat(n), ")".repeat(n)),
        149,
    );
    check(
        "parenthesized sums",
        |n| {
            format!(
                "{} > 0",
                (0..n).fold("a".to_string(), |x, i| format!("({x} + {i})"))
            )
        },
        50,
    );
    check("sums", |n| format!("a{} > 0", " + 1".repeat(n)), 75);
    check(
        "conditional chains",
        |n| {
            let chain: String = (0..n).map(|i| format!("c{i} ? {i} : ")).collect();
            format!("({chain}0) > 0")
        },
        75,
    );
    check(
        "method chains",
        |n| format!("a{} > 0", ".trim()".repeat(n)),
        75,
    );
    check("index chains", |n| format!("a{} > 0", "[0]".repeat(n)), 75);
    check("field chains", |n| format!("a{} > 0", ".b".repeat(n)), 75);
}

/// Parentheses are not nodes of CEL's syntax tree and do not count toward
/// the depth limit: 120 redundant pairs around a shallow expression convert
/// on every dialect (conformance SPEC.md, "Limits";
/// `limits/redundant_parentheses_beyond_depth_converts`).
#[test]
fn redundant_parentheses_past_the_depth_limit_convert() {
    on_small_stack(|| {
        let cel = format!("{}age{} > 1", "(".repeat(120), ")".repeat(120));
        for dialect in DIALECTS {
            let options = Options::new().dialect(dialect);
            assert_eq!(convert(&cel, &options).unwrap(), "age > 1", "{dialect:?}");
            assert_eq!(
                convert_parameterized(&cel, &options).unwrap(),
                convert_parameterized("age > 1", &options).unwrap(),
                "{dialect:?}"
            );
        }
    });
}

#[test]
fn nesting_past_the_parser_limit_is_limit_exceeded() {
    on_small_stack(|| {
        let cel = format!("{}a{} > 0", "(".repeat(151), ")".repeat(151));
        let err = convert(&cel, &Options::new()).unwrap_err();
        assert_eq!(err.kind(), "limit-exceeded", "{err}");
        // Brackets inside a string literal do not count.
        let cel = format!(r#"name == "{}""#, "(".repeat(1000));
        assert!(convert(&cel, &Options::new()).is_ok());
        // The parser's own recursion limit is a limit, not a syntax error.
        let cel = format!("a{} > 0", " + 1".repeat(1000));
        let err = convert(&cel, &Options::new()).unwrap_err();
        assert_eq!(err.kind(), "limit-exceeded", "{err}");
    });
}
