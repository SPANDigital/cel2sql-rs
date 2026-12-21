//! The shared cel2sql conformance suite: text, parameter and error checks.
//!
//! Every case of `conformance/cases` runs on every dialect the suite defines;
//! a dialect this library does not implement is skipped. No database is
//! needed. The runner applies the gaps rule of `conformance/gaps.yaml`,
//! checks each claimed capability with a probe, prints a tally per dialect,
//! and fails if any unit fails.
//!
//! `cargo test --test conformance` runs it; `CONFORMANCE_VERBOSE=1` also
//! lists the expected failures.

mod rules;
mod suite;

use std::collections::BTreeMap;
use std::process::ExitCode;

use cel2sql::Dialect;
use suite::{Outcome, Suite};

/// A probe per capability: (environment, CEL, a fragment the PostgreSQL
/// output must contain).
const PROBES: &[(&str, &str, &str, &str)] = &[
    ("regex", "default", r#"name.matches("a+")"#, "~"),
    (
        "matches-function",
        "default",
        r#"matches(name, "a+")"#,
        "name ~ 'a+'",
    ),
    (
        "format",
        "default",
        r#""%s!".format([name]) == "a!""#,
        "FORMAT(",
    ),
    (
        "strings-ext",
        "default",
        r#"name.lowerAscii() == "a" && name.split(",").join("-") == "a""#,
        "LOWER(",
    ),
    (
        "native-arrays",
        "default",
        r#""a" in string_list && string_list[0] == "a""#,
        "ANY(string_list)",
    ),
    (
        "json",
        "product",
        r#"product.metadata.brand == "Acme""#,
        "->>",
    ),
    (
        "object-types",
        "product",
        "product.price > 1.0",
        "product.price",
    ),
    (
        "sql-date-types",
        "sql-datetime",
        r#"birthday + interval(1, DAY) > date("2000-01-01") && scheduled_at.getMonth() == 1 && current_date() > birthday"#,
        "INTERVAL '1 DAY'",
    ),
];

/// Checks of the library's claims and of the runner itself; each returns
/// the problems it found.
fn self_checks(suite: &Suite) -> Vec<String> {
    let mut problems = Vec::new();
    // VERSION is pinned and the suite loaded.
    if suite.version.is_empty() {
        problems.push("conformance/VERSION is empty".into());
    }
    if suite.cases.is_empty() {
        problems.push("no cases loaded".into());
    }
    // gaps.yaml names only real cases and dialects, on which the case runs.
    problems.extend(suite::check_gaps_file(suite));
    // Every claimed capability has a probe, and every probe passes.
    let mut probed: Vec<&str> = PROBES.iter().map(|p| p.0).collect();
    probed.sort_unstable();
    let mut claimed = suite::CAPABILITIES.to_vec();
    claimed.sort_unstable();
    if probed != claimed {
        problems.push(format!(
            "capabilities claimed {claimed:?} but probed {probed:?}"
        ));
    }
    for (capability, env, cel, fragment) in PROBES {
        let options = suite::build_options(suite, env, Dialect::PostgreSql);
        match cel2sql::convert(cel, &options) {
            Ok(sql) if sql.contains(fragment) => {}
            Ok(sql) => problems.push(format!(
                "capability {capability}: probe gave {sql:?}, without {fragment:?}"
            )),
            Err(e) => problems.push(format!("capability {capability}: probe failed: {e}")),
        }
    }
    // type-check is not claimed: an ill-typed expression converts. When this
    // fails the library has grown a type checker; claim type-check and teach
    // the runner about compile errors.
    if suite::CAPABILITIES.contains(&"type-check") {
        problems.push("type-check is claimed, but cel2sql has no type checker".into());
    }
    let options = suite::build_options(suite, "default", Dialect::PostgreSql);
    match cel2sql::convert("name == 1", &options) {
        Ok(sql) if sql == "name = 1" => {}
        other => problems.push(format!(
            "type-check probe: `name == 1` should convert to `name = 1`, got {other:?}"
        )),
    }
    problems
}

fn main() -> ExitCode {
    let suite = suite::load_suite(&suite::suite_dir());
    let verbose = std::env::var_os("CONFORMANCE_VERBOSE").is_some();

    let mut tally: BTreeMap<&str, BTreeMap<Outcome, usize>> = BTreeMap::new();
    let mut skips: BTreeMap<String, BTreeMap<&str, usize>> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut expected = Vec::new();
    for case in &suite.cases {
        for &dialect in suite::DIALECT_NAMES {
            let unit = suite::run_unit(&suite, case, dialect);
            let (outcome, why) = suite::finish(&suite, case, dialect, &unit);
            *tally
                .entry(dialect)
                .or_default()
                .entry(outcome)
                .or_default() += 1;
            match outcome {
                Outcome::Skipped => {
                    *skips.entry(why).or_default().entry(dialect).or_default() += 1;
                }
                Outcome::Failed => failures.push(why),
                Outcome::ExpectedFail => expected.push(format!(
                    "{} on {dialect}:\n  {}",
                    case.id,
                    unit.failures.join("\n  ")
                )),
                Outcome::Passed => {}
            }
        }
    }

    let mut problems = self_checks(&suite);
    problems.extend(rules::check());

    println!(
        "conformance suite {} - {} cases\n",
        suite.version,
        suite.cases.len()
    );
    println!(
        "{:<11} {:>7} {:>13} {:>8} {:>7}",
        "dialect", "passed", "expected-fail", "skipped", "failed"
    );
    for &dialect in suite::DIALECT_NAMES {
        let n = &tally[dialect];
        let get = |o| n.get(&o).copied().unwrap_or(0);
        println!(
            "{dialect:<11} {:>7} {:>13} {:>8} {:>7}",
            get(Outcome::Passed),
            get(Outcome::ExpectedFail),
            get(Outcome::Skipped),
            get(Outcome::Failed)
        );
    }
    println!("skipped, by reason:");
    for (reason, per) in &skips {
        let per: Vec<String> = per.iter().map(|(d, n)| format!("{d} {n}")).collect();
        println!("  {reason}: {}", per.join(", "));
    }
    if verbose {
        println!("\nexpected failures (conformance/gaps.yaml):");
        for e in &expected {
            println!("{e}");
        }
    }
    for f in &failures {
        println!("\nFAILED: {f}");
    }
    for p in &problems {
        println!("\nPROBLEM: {p}");
    }
    if failures.is_empty() && problems.is_empty() {
        println!("\nconformance: ok");
        ExitCode::SUCCESS
    } else {
        println!(
            "\nconformance: {} failed unit(s), {} problem(s)",
            failures.len(),
            problems.len()
        );
        ExitCode::FAILURE
    }
}
