//! The shared cel2sql conformance suite: execution (`rows`) checks.
//!
//! For every case with `rows`, on each of PostgreSQL, MySQL, SQLite, DuckDB
//! and OpenSearch that the case lists under `sql`, the unit is run again with
//! a live database: the SQL this library generated is executed against the
//! suite's own fixtures (`conformance/fixtures/ddl/<engine>.sql`,
//! `fixtures/opensearch/`) and must select exactly `rows.ids`. Where the case
//! has `params` for the engine, the parameterized SQL is executed too, with
//! its bound values. The text and parameter checks are repeated, as a unit
//! passes or fails as a whole, and `conformance/gaps.yaml` applies as in the
//! text runner.
//!
//! Engines (`CEL2SQL_RS_ROWS_ENGINES`, a comma-separated list; default
//! `sqlite,duckdb,postgresql,mysql`, plus `opensearch` when it is enabled):
//!
//! - SQLite and DuckDB run in memory, through the bundled libraries.
//! - PostgreSQL and MySQL run in containers started with testcontainers
//!   (`CEL2SQL_RS_POSTGRES_IMAGE`, default `postgres:16`;
//!   `CEL2SQL_RS_MYSQL_IMAGE`, default `mysql:8.4`; without those,
//!   `CEL2SQL_CONFORMANCE_POSTGRESQL_VERSION` and
//!   `CEL2SQL_CONFORMANCE_MYSQL_VERSION` give the tag, as SPEC.md asks), or
//!   on a running server
//!   (`CEL2SQL_RS_POSTGRES_URL`, `CEL2SQL_RS_MYSQL_URL`), in a database
//!   `conformance` that is dropped and recreated.
//! - OpenSearch is opt-in: `CEL2SQL_RS_TEST_OPENSEARCH=1` starts a 3.5.0 node
//!   (or `CEL2SQL_CONFORMANCE_OPENSEARCH_VERSION`; one node, no security
//!   plugin, a 512 MB heap), or
//!   `CEL2SQL_RS_OPENSEARCH_URL` names a running one. A query that runs only
//!   on the SQL plugin's legacy engine fails. The run raises the node's
//!   persistent `script.context.filter.max_compilations_rate` and restores
//!   its previous value when the engine is closed.
//!
//! An engine that is selected but cannot be opened fails the run.
//! `CEL2SQL_RS_DUCKDB_SCRIPT=<path>` also writes the DuckDB units' inline
//! queries as a script for the DuckDB CLI, to check other DuckDB versions.
//!
//! `cargo test -p cel2sql-rows` runs it; `CONFORMANCE_VERBOSE=1` also lists
//! the expected failures.

#[allow(dead_code)]
#[path = "../../../tests/conformance/suite.rs"]
mod suite;

mod engines;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use engines::{BoxError, Session};
use suite::{Outcome, Suite};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::SyncRunner;
use testcontainers::{Container, GenericImage, Image, ImageExt};

const OPENSEARCH_IMAGE: (&str, &str) = ("opensearchproject/opensearch", "3.5.0");

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// `name:tag` from an environment variable, or the default, whose tag
/// `CEL2SQL_CONFORMANCE_<ENGINE>_VERSION` replaces when it is set (SPEC.md,
/// "Tested engines").
fn image(var: &str, engine: &str, default: &str) -> (String, String) {
    let default = match (
        env(&format!(
            "CEL2SQL_CONFORMANCE_{}_VERSION",
            engine.to_ascii_uppercase()
        )),
        default.rsplit_once(':'),
    ) {
        (Some(version), Some((name, _))) => format!("{name}:{}", version.trim()),
        _ => default.to_string(),
    };
    let reference = env(var).unwrap_or(default);
    match reference.rsplit_once(':') {
        Some((name, tag)) if !tag.contains('/') => (name.to_string(), tag.to_string()),
        _ => (reference, "latest".to_string()),
    }
}

/// A container image at the tag the environment asks for.
fn start<I: Image>(
    image: I,
    var: &str,
    engine: &str,
    default: &str,
) -> Result<(Container<I>, String), BoxError> {
    let (name, tag) = self::image(var, engine, default);
    let reference = format!("{name}:{tag}");
    let container = image
        .with_name(name)
        .with_tag(tag)
        .with_startup_timeout(Duration::from_secs(300))
        .start()
        .map_err(|e| format!("starting {reference}: {e}"))?;
    Ok((container, reference))
}

/// An open engine, and whatever must outlive it (its container).
struct Opened {
    session: Session,
    /// Where the engine runs: an image, a URL, or "in memory".
    origin: String,
    _container: Option<Box<dyn std::any::Any>>,
}

fn open(engine: &str) -> Result<Opened, BoxError> {
    match engine {
        "sqlite" => Ok(Opened {
            session: engines::open_sqlite()?,
            origin: "in memory, bundled".into(),
            _container: None,
        }),
        "duckdb" => Ok(Opened {
            session: engines::open_duckdb()?,
            origin: "in memory, bundled".into(),
            _container: None,
        }),
        "postgresql" => {
            if let Some(url) = env("CEL2SQL_RS_POSTGRES_URL") {
                return Ok(Opened {
                    session: engines::open_postgresql(&url)?,
                    origin: "CEL2SQL_RS_POSTGRES_URL".into(),
                    _container: None,
                });
            }
            let (c, reference) = start(
                testcontainers_modules::postgres::Postgres::default(),
                "CEL2SQL_RS_POSTGRES_IMAGE",
                "postgresql",
                "postgres:16",
            )?;
            let url = format!(
                "host={} port={} user=postgres password=postgres dbname=postgres",
                c.get_host()?,
                c.get_host_port_ipv4(5432)?
            );
            Ok(Opened {
                session: engines::open_postgresql(&url)?,
                origin: reference,
                _container: Some(Box::new(c)),
            })
        }
        "mysql" => {
            if let Some(url) = env("CEL2SQL_RS_MYSQL_URL") {
                return Ok(Opened {
                    session: engines::open_mysql(&url)?,
                    origin: "CEL2SQL_RS_MYSQL_URL".into(),
                    _container: None,
                });
            }
            let (c, reference) = start(
                testcontainers_modules::mysql::Mysql::default(),
                "CEL2SQL_RS_MYSQL_IMAGE",
                "mysql",
                "mysql:8.4",
            )?;
            let url = format!(
                "mysql://root@{}:{}/",
                c.get_host()?,
                c.get_host_port_ipv4(3306)?
            );
            Ok(Opened {
                session: engines::open_mysql(&url)?,
                origin: reference,
                _container: Some(Box::new(c)),
            })
        }
        "opensearch" => {
            if let Some(url) = env("CEL2SQL_RS_OPENSEARCH_URL") {
                engines::wait_for_opensearch(&url, Duration::from_secs(60))?;
                return Ok(Opened {
                    session: engines::open_opensearch(&url)?,
                    origin: "CEL2SQL_RS_OPENSEARCH_URL".into(),
                    _container: None,
                });
            }
            let (name, tag) = OPENSEARCH_IMAGE;
            let tag = env("CEL2SQL_CONFORMANCE_OPENSEARCH_VERSION")
                .map(|v| v.trim().to_string())
                .unwrap_or_else(|| tag.to_string());
            let tag = tag.as_str();
            let c = GenericImage::new(name, tag)
                .with_exposed_port(9200.tcp())
                .with_wait_for(WaitFor::message_on_stdout("started"))
                .with_env_var("discovery.type", "single-node")
                .with_env_var("DISABLE_SECURITY_PLUGIN", "true")
                .with_env_var("DISABLE_INSTALL_DEMO_CONFIG", "true")
                .with_env_var("OPENSEARCH_JAVA_OPTS", "-Xms512m -Xmx512m")
                .with_startup_timeout(Duration::from_secs(300))
                .start()
                .map_err(|e| format!("starting {name}:{tag}: {e}"))?;
            let url = format!("http://{}:{}", c.get_host()?, c.get_host_port_ipv4(9200)?);
            engines::wait_for_opensearch(&url, Duration::from_secs(300))?;
            Ok(Opened {
                session: engines::open_opensearch(&url)?,
                origin: format!("{name}:{tag}"),
                _container: Some(Box::new(c)),
            })
        }
        other => Err(format!("unknown engine {other:?}").into()),
    }
}

fn selected_engines() -> Vec<String> {
    if let Some(list) = env("CEL2SQL_RS_ROWS_ENGINES") {
        return list
            .split(',')
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
            .collect();
    }
    let mut engines: Vec<String> = ["sqlite", "duckdb", "postgresql", "mysql"]
        .map(String::from)
        .to_vec();
    if env("CEL2SQL_RS_TEST_OPENSEARCH").is_some() || env("CEL2SQL_RS_OPENSEARCH_URL").is_some() {
        engines.push("opensearch".into());
    }
    engines
}

#[derive(Default)]
struct Tally {
    origin: String,
    version: String,
    outcomes: BTreeMap<Outcome, usize>,
    inline: usize,
    params: usize,
}

/// Every rows unit of one engine, through the gaps rule.
fn run_engine(
    suite: &Suite,
    engine: &str,
    session: &mut Session,
    tally: &mut Tally,
    failures: &mut Vec<String>,
    expected: &mut Vec<String>,
) {
    for case in &suite.cases {
        if !suite::rows_apply(suite, case, engine) {
            continue;
        }
        let unit = suite::run_unit_on(suite, case, engine, Some(session.engine.as_mut()));
        tally.inline += unit.rows_inline;
        tally.params += unit.rows_params;
        let (outcome, why) = suite::finish(suite, case, engine, &unit);
        *tally.outcomes.entry(outcome).or_default() += 1;
        match outcome {
            Outcome::Failed => failures.push(why),
            Outcome::ExpectedFail => expected.push(format!(
                "{} on {engine}:\n  {}",
                case.id,
                unit.failures.join("\n  ")
            )),
            Outcome::Skipped => failures.push(format!(
                "{} on {engine} was skipped with an engine: {why}",
                case.id
            )),
            Outcome::Passed => {}
        }
    }
}

/// The DuckDB units' inline queries as a script for the DuckDB CLI: the
/// fixtures, then one row per unit, `case id, ids selected, ids wanted`
/// (`duckdb -csv -noheader < script`; a query that fails prints an error
/// instead of its row).
fn duckdb_script(suite: &Suite) -> String {
    let mut out = String::new();
    for statement in engines::fixture_statements("duckdb") {
        writeln!(out, "{statement}").unwrap();
    }
    for case in &suite.cases {
        if !suite::rows_apply(suite, case, "duckdb") {
            continue;
        }
        let rows = case.rows.as_ref().unwrap();
        let options = suite::build_options(suite, &case.env, cel2sql::Dialect::DuckDb);
        let Ok(sql) = cel2sql::convert(&case.cel, &options) else {
            continue;
        };
        let query = suite::rows_query("duckdb", &rows.dataset, &sql);
        let want: Vec<String> = rows.ids.iter().map(i64::to_string).collect();
        writeln!(
            out,
            "SELECT '{}', (SELECT coalesce(string_agg(CAST(id AS VARCHAR), ',' ORDER BY id), '') FROM ({})), '{}';",
            case.id,
            query,
            want.join(",")
        )
        .unwrap();
    }
    out
}

fn main() -> ExitCode {
    let suite = suite::load_suite(&suite::suite_dir());
    let verbose = env("CONFORMANCE_VERBOSE").is_some();
    // gaps.yaml names only real cases and dialects, on which the case runs,
    // as the text runner requires.
    let mut problems = suite::check_gaps_file(&suite);
    let mut failures = Vec::new();
    let mut expected = Vec::new();
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();

    // Every engine has cases to execute; an empty list would pass silently.
    for &engine in suite::ENGINE_NAMES {
        if !suite
            .cases
            .iter()
            .any(|c| suite::rows_apply(&suite, c, engine))
        {
            problems.push(format!("no rows checks apply on {engine}"));
        }
    }
    if let Some(path) = env("CEL2SQL_RS_DUCKDB_SCRIPT")
        && let Err(e) = std::fs::write(&path, duckdb_script(&suite))
    {
        problems.push(format!("writing {path}: {e}"));
    }

    let engines = selected_engines();
    // A selection that names no engine (`CEL2SQL_RS_ROWS_ENGINES=', ,'`)
    // would run nothing and pass.
    if engines.is_empty() {
        problems.push(
            "CEL2SQL_RS_ROWS_ENGINES selects no engine (expected a comma-separated list)".into(),
        );
    }
    for engine in &engines {
        if !suite::ENGINE_NAMES.contains(&engine.as_str()) {
            problems.push(format!("{engine:?} is not an engine of the suite"));
            continue;
        }
        eprintln!("rows: opening {engine}");
        // Each engine, and its container, is dropped before the next opens.
        let mut opened = match open(engine) {
            Ok(o) => o,
            Err(e) => {
                problems.push(format!(
                    "{engine}: could not open the engine: {e} (choose engines with CEL2SQL_RS_ROWS_ENGINES)"
                ));
                continue;
            }
        };
        let mut tally = Tally {
            origin: opened.origin.clone(),
            version: opened.session.version.clone(),
            ..Tally::default()
        };
        run_engine(
            &suite,
            engine,
            &mut opened.session,
            &mut tally,
            &mut failures,
            &mut expected,
        );
        tallies.insert(engine.clone(), tally);
        drop(opened);
    }

    println!(
        "conformance suite {} - rows checks (execution)\n",
        suite.version
    );
    println!(
        "{:<11} {:>7} {:>13} {:>7} {:>7} {:>6}  version",
        "engine", "passed", "expected-fail", "failed", "inline", "bound"
    );
    for engine in &engines {
        let Some(t) = tallies.get(engine) else {
            println!("{engine:<11} not run");
            continue;
        };
        let get = |o| t.outcomes.get(&o).copied().unwrap_or(0);
        println!(
            "{engine:<11} {:>7} {:>13} {:>7} {:>7} {:>6}  {} ({})",
            get(Outcome::Passed),
            get(Outcome::ExpectedFail),
            get(Outcome::Failed) + get(Outcome::Skipped),
            t.inline,
            t.params,
            t.version,
            t.origin
        );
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
        println!("\nrows: ok");
        ExitCode::SUCCESS
    } else {
        println!(
            "\nrows: {} failed unit(s), {} problem(s)",
            failures.len(),
            problems.len()
        );
        ExitCode::FAILURE
    }
}
