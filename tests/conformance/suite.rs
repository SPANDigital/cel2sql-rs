//! The conformance suite as data, and the checks for one case on one dialect.
//!
//! The suite is a pinned copy of
//! <https://github.com/SPANDigital/cel2sql-conformance> under `conformance/`
//! at the ref in `conformance/VERSION` (see `scripts/sync-conformance.sh`).
//! Its SPEC.md is normative; this module follows it. The cases this library
//! is known to fail are listed in `conformance/gaps.yaml`, which belongs to
//! this repository.
//!
//! One case on one dialect is one *unit*: its text, parameter and rows checks
//! pass or fail together, and `gaps.yaml` lists units.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use cel2sql::{Dialect, Error, FieldSchema, Options, Schema, Value};
use serde_norway::Value as Yaml;

/// Every dialect the suite defines, in reporting order.
pub const DIALECT_NAMES: &[&str] = &[
    "postgresql",
    "mysql",
    "sqlite",
    "duckdb",
    "bigquery",
    "spark",
    "opensearch",
];

/// The dialects whose SQL the suite also executes.
pub const ENGINE_NAMES: &[&str] = &["postgresql", "mysql", "sqlite", "duckdb", "opensearch"];

/// The dialects this runner claims: those the library implements. The
/// others are skipped as "dialect not implemented", which keeps gaps.yaml a
/// list of defects in what is implemented.
pub fn claimed_dialect(name: &str) -> Option<Dialect> {
    Dialect::from_name(name)
}

/// What this library can do, in the suite's vocabulary. Each claim has a
/// probe (`main.rs`). `type-check` is absent: cel2sql parses CEL and never
/// type-checks it, so an ill-typed expression such as `name == 1` converts.
///
/// `sql-date-types` is claimed with a caveat: nothing is typed. `date()`,
/// `time()`, `datetime()`, `interval(n, UNIT)`, `current_date()` and the
/// accessors are recognised by name, on any operand. `matches-function` is
/// claimed as the parser has no notion of declared functions.
pub const CAPABILITIES: &[&str] = &[
    "regex",
    "matches-function",
    "format",
    "strings-ext",
    "native-arrays",
    "json",
    "object-types",
    "sql-date-types",
];

pub const KIND_COMPILE_ERROR: &str = "compile-error";

/// The error kinds this library can tell apart: every kind but
/// `compile-error`, which needs a type checker.
const KNOWN_KINDS: &[&str] = &[
    "unsupported-expression",
    "unsupported-dialect-feature",
    "invalid-field-name",
    "invalid-arguments",
    "invalid-regex",
    "invalid-duration",
    "limit-exceeded",
];

/// `conformance/` of this repository: next to the manifest of the package
/// being tested, or of its parent (the rows checks are the `rows/` package).
pub fn suite_dir() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .take(2)
        .map(|d| d.join("conformance"))
        .find(|d| d.join("VERSION").is_file())
        .unwrap_or_else(|| manifest.join("conformance"))
}

/// What a rows check asserts: the ids the generated SQL selects from the
/// dataset's fixtures. The text runner only reads whether it applies.
#[derive(Debug)]
pub struct Rows {
    pub dataset: String,
    pub ids: BTreeSet<i64>,
    pub excepted: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Case {
    pub id: String,
    pub cel: String,
    pub env: String,
    pub requires: Vec<String>,
    pub sql: BTreeMap<String, String>,
    pub params_sql: BTreeMap<String, String>,
    pub params_values: Vec<(String, Yaml)>,
    pub error_kind: String,
    pub error_dialects: Vec<String>,
    pub unsupported: BTreeMap<String, String>,
    pub rows: Option<Rows>,
}

#[derive(Debug)]
pub struct Environment {
    pub dataset: Option<String>,
    pub requires: Vec<String>,
    /// Variable name to neutral type, in file order.
    pub variables: Vec<(String, String)>,
    /// Table name to its columns, in file order.
    pub schemas: Option<Vec<(String, Vec<Yaml>)>>,
    /// Variable name to the SQL name of its column (`column_aliases`), in
    /// file order.
    pub column_aliases: Vec<(String, String)>,
}

#[derive(Debug)]
pub struct Gap {
    pub id: String,
    pub dialects: Vec<String>,
    pub reason: String,
}

impl Gap {
    pub fn covers(&self, dialect: &str) -> bool {
        self.dialects.is_empty() || self.dialects.iter().any(|d| d == dialect)
    }
}

pub struct Suite {
    pub version: String,
    pub cases: Vec<Case>,
    pub environments: BTreeMap<String, Environment>,
    /// Dataset to its columns (name, neutral type), in file order.
    pub datasets: BTreeMap<String, Vec<(String, String)>>,
    pub gaps: Vec<Gap>,
}

impl Suite {
    pub fn gap_for(&self, case_id: &str, dialect: &str) -> Option<&Gap> {
        self.gaps
            .iter()
            .rev()
            .find(|g| g.id == case_id && g.covers(dialect))
    }
}

fn read_yaml(path: &Path) -> Yaml {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    serde_norway::from_str(&text).unwrap_or_else(|e| panic!("parsing {}: {e}", path.display()))
}

fn get<'a>(v: &'a Yaml, key: &str) -> Option<&'a Yaml> {
    v.as_mapping()
        .and_then(|m| m.get(key))
        .filter(|x| !x.is_null())
}

fn string(v: &Yaml) -> String {
    match v {
        Yaml::String(s) => s.clone(),
        Yaml::Number(n) => n.to_string(),
        Yaml::Bool(b) => b.to_string(),
        other => panic!("expected a scalar, got {other:?}"),
    }
}

fn strings(v: Option<&Yaml>) -> Vec<String> {
    v.and_then(Yaml::as_sequence)
        .map(|s| s.iter().map(string).collect())
        .unwrap_or_default()
}

fn pairs(v: Option<&Yaml>) -> Vec<(String, Yaml)> {
    v.and_then(Yaml::as_mapping)
        .map(|m| m.iter().map(|(k, v)| (string(k), v.clone())).collect())
        .unwrap_or_default()
}

fn text_map(case_id: &str, what: &str, v: Option<&Yaml>) -> BTreeMap<String, String> {
    pairs(v)
        .into_iter()
        .map(|(dialect, text)| match text {
            Yaml::String(s) => (dialect, s),
            other => panic!("{case_id}: {what}.{dialect} is not a string: {other:?}"),
        })
        .collect()
}

fn load_case(raw: &Yaml) -> Case {
    let id = string(get(raw, "id").expect("case id"));
    let params = get(raw, "params");
    let error = get(raw, "error");
    let rows = get(raw, "rows").map(|r| Rows {
        dataset: string(get(r, "dataset").expect("rows.dataset")),
        ids: get(r, "ids")
            .and_then(Yaml::as_sequence)
            .map(|s| s.iter().map(|i| i.as_i64().expect("rows id")).collect())
            .unwrap_or_default(),
        excepted: pairs(get(r, "except"))
            .into_iter()
            .map(|(k, _)| k)
            .collect(),
    });
    let params_values = params
        .and_then(|p| get(p, "values"))
        .and_then(Yaml::as_sequence)
        .map(|vals| {
            vals.iter()
                .map(|v| {
                    let entry = pairs(Some(v));
                    assert_eq!(
                        entry.len(),
                        1,
                        "{id}: a params value must be a one-entry map"
                    );
                    entry.into_iter().next().unwrap()
                })
                .collect()
        })
        .unwrap_or_default();
    Case {
        cel: string(get(raw, "cel").expect("cel")),
        env: string(get(raw, "env").expect("env")),
        requires: strings(get(raw, "requires")),
        sql: text_map(&id, "sql", get(raw, "sql")),
        params_sql: text_map(&id, "params.sql", params.and_then(|p| get(p, "sql"))),
        params_values,
        error_kind: error
            .and_then(|e| get(e, "kind"))
            .map(string)
            .unwrap_or_default(),
        error_dialects: strings(error.and_then(|e| get(e, "dialects"))),
        unsupported: pairs(get(raw, "unsupported"))
            .into_iter()
            .map(|(k, v)| (k, string(&v)))
            .collect(),
        rows,
        id,
    }
}

pub fn load_cases(dir: &Path) -> Vec<Case> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("cases"))
        .expect("conformance/cases")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no case files under {}", dir.display());
    let mut seen = BTreeSet::new();
    let mut cases = Vec::new();
    for path in files {
        let group = path.file_stem().unwrap().to_string_lossy().to_string();
        let doc = read_yaml(&path);
        for raw in doc.as_sequence().into_iter().flatten() {
            let case = load_case(raw);
            assert!(
                case.id.starts_with(&format!("{group}/")) && case.id.matches('/').count() == 1,
                "{}: case id {:?} is not {group}/<name>",
                path.display(),
                case.id
            );
            assert!(
                seen.insert(case.id.clone()),
                "duplicate case id {:?}",
                case.id
            );
            cases.push(case);
        }
    }
    cases
}

pub fn load_gaps(path: &Path) -> Vec<Gap> {
    let doc = read_yaml(path);
    doc.as_sequence()
        .into_iter()
        .flatten()
        .map(|raw| Gap {
            id: get(raw, "id").map(string).unwrap_or_default(),
            dialects: strings(get(raw, "dialects")),
            reason: get(raw, "reason")
                .map(string)
                .unwrap_or_default()
                .trim()
                .to_string(),
        })
        .collect()
}

pub fn load_suite(dir: &Path) -> Suite {
    let envs = read_yaml(&dir.join("environments.yaml"));
    let environments = pairs(Some(&envs))
        .into_iter()
        .map(|(name, raw)| {
            let env = Environment {
                dataset: get(&raw, "dataset").map(string),
                requires: strings(get(&raw, "requires")),
                variables: pairs(get(&raw, "variables"))
                    .into_iter()
                    .map(|(k, v)| (k, string(&v)))
                    .collect(),
                schemas: get(&raw, "schemas").map(|s| {
                    pairs(Some(s))
                        .into_iter()
                        .map(|(t, cols)| (t, cols.as_sequence().cloned().unwrap_or_default()))
                        .collect()
                }),
                column_aliases: pairs(get(&raw, "column_aliases"))
                    .into_iter()
                    .map(|(k, v)| (k, string(&v)))
                    .collect(),
            };
            (name, env)
        })
        .collect();
    let ds = read_yaml(&dir.join("fixtures").join("datasets.yaml"));
    let datasets = pairs(Some(&ds))
        .into_iter()
        .map(|(name, raw)| {
            let cols = pairs(get(&raw, "columns"))
                .into_iter()
                .map(|(k, v)| (k, string(&v)))
                .collect();
            (name, cols)
        })
        .collect();
    Suite {
        version: std::fs::read_to_string(dir.join("VERSION"))
            .expect("conformance/VERSION")
            .trim()
            .to_string(),
        cases: load_cases(dir),
        environments,
        datasets,
        gaps: load_gaps(&dir.join("gaps.yaml")),
    }
}

// ---------------------------------------------------------------------------
// Environments
// ---------------------------------------------------------------------------

/// `V` of `map<K,V>`: `map<string,list<string>>` gives `list<string>`.
fn map_value_type(neutral: &str) -> String {
    let inner = &neutral.trim()["map<".len()..neutral.trim().len() - 1];
    inner
        .split_once(',')
        .expect("map<K,V>")
        .1
        .trim()
        .to_string()
}

fn field(name: &str, neutral: &str) -> FieldSchema {
    let t = neutral.trim();
    if t.starts_with("list<") && t.ends_with('>') {
        return FieldSchema::new(name, t)
            .repeated()
            .element_type(t[5..t.len() - 1].trim());
    }
    if t.starts_with("map<") && t.ends_with('>') {
        return FieldSchema::new(name, t).json(false);
    }
    FieldSchema::new(name, t)
}

fn schema_field(raw: &Yaml) -> FieldSchema {
    let flag = |k: &str| get(raw, k).and_then(Yaml::as_bool).unwrap_or(false);
    let mut f = FieldSchema::new(
        string(get(raw, "name").expect("schema field name")),
        // No declared type: the schema does not say (SPEC.md, "Addition
        // and concatenation": such a column is not a string).
        get(raw, "type").map(string).unwrap_or_default(),
    );
    f.repeated = flag("repeated");
    f.is_json = flag("json");
    f.is_jsonb = flag("jsonb");
    f.element_type = get(raw, "element_type").map(string).unwrap_or_default();
    f
}

/// The options that stand in for a CEL environment (SPEC.md,
/// "Environments"): cel2sql has no type checker and takes no variable
/// declarations, so
///
/// - `schemas`: an environment's `schemas` block, keyed by table, or else one
///   schema, keyed by the dataset name, built from the dataset's columns (or
///   from `variables` without a dataset): a `list<T>` is a repeated field and
///   a `map<K,V>` a JSON field;
/// - `json_variable`: every `map<K,V>` variable, with `V`, the CEL type of
///   its values, and every `dyn` variable, with no value type;
/// - `column_alias`: every entry of the environment's `column_aliases`.
pub fn build_options(suite: &Suite, env_name: &str, dialect: Dialect) -> Options {
    let env = &suite.environments[env_name];
    // Every declared variable, used or not (SPEC.md, "JSON lists": the
    // PostgreSQL column name of an iteration variable).
    let mut options = Options::new()
        .dialect(dialect)
        .variables(env.variables.iter().map(|(name, _)| name.clone()));
    for (name, t) in &env.variables {
        if t.trim().starts_with("map<") {
            options = options.json_variable(name, Some(&map_value_type(t)));
        } else if t.trim() == "dyn" {
            options = options.json_variable(name, None);
        }
    }
    // A variable written with its column's SQL name; the CEL names stay for
    // everything else (SPEC.md, "Environments", "Column aliases").
    for (name, column) in &env.column_aliases {
        options = options.column_alias(name, column);
    }
    if let Some(schemas) = &env.schemas {
        for (table, cols) in schemas {
            options = options.schema(table, Schema::new(cols.iter().map(schema_field).collect()));
        }
        // A list of rows, `list<object<T>>`: a repeated field whose element
        // has the fields of table T, in a schema of its own.
        let rows: Vec<FieldSchema> = env
            .variables
            .iter()
            .filter_map(|(name, t)| {
                let t = t.trim();
                let table = t.strip_prefix("list<object<")?.strip_suffix(">>")?.trim();
                let (_, cols) = schemas.iter().find(|(n, _)| n == table)?;
                Some(
                    FieldSchema::new(name, t)
                        .repeated()
                        .with_schema(cols.iter().map(schema_field).collect()),
                )
            })
            .collect();
        if !rows.is_empty() {
            options = options.schema(env_name, Schema::new(rows));
        }
        return options;
    }
    let (table, columns): (&str, &Vec<(String, String)>) = match &env.dataset {
        Some(ds) => (
            ds,
            suite
                .datasets
                .get(ds)
                .unwrap_or_else(|| panic!("environment {env_name}: no dataset {ds}")),
        ),
        None => (env_name, &env.variables),
    };
    options.schema(
        table,
        Schema::new(columns.iter().map(|(n, t)| field(n, t)).collect()),
    )
}

pub fn missing_capability(suite: &Suite, case: &Case) -> Option<String> {
    let env_requires = suite
        .environments
        .get(&case.env)
        .map(|e| e.requires.clone())
        .unwrap_or_default();
    env_requires
        .into_iter()
        .chain(case.requires.iter().cloned())
        .find(|c| !CAPABILITIES.contains(&c.as_str()))
}

// ---------------------------------------------------------------------------
// One unit
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct UnitResult {
    /// Non-empty: the unit is not asserted, and why.
    pub skip: String,
    pub failures: Vec<String>,
    /// SPEC.md asserts rows for this unit (run by the rows runner).
    pub rows_applies: bool,
    /// Rows checks executed with the inline SQL.
    pub rows_inline: usize,
    /// Rows checks executed with the parameterized SQL and its values.
    pub rows_params: usize,
}

/// One database session with the suite's fixtures loaded, as the rows
/// runner opens it (`rows/`).
pub trait Engine {
    /// Runs `query`, with `params` bound to its placeholders when given,
    /// and returns the ids of the rows it selects.
    fn query_ids(&mut self, query: &str, params: Option<&[Value]>) -> Result<Vec<i64>, String>;
}

pub fn skip_reason(suite: &Suite, case: &Case, dialect: &str) -> String {
    if claimed_dialect(dialect).is_none() {
        return "dialect not implemented".into();
    }
    if let Some(cap) = missing_capability(suite, case) {
        return format!("missing capability: {cap}");
    }
    if case.unsupported.contains_key(dialect) {
        return "unsupported by the suite on this dialect".into();
    }
    if case.error_dialects.iter().any(|d| d == dialect) {
        return String::new();
    }
    if !case.sql.contains_key(dialect) && !case.params_sql.contains_key(dialect) {
        return "not asserted by the suite on this dialect".into();
    }
    String::new()
}

pub fn rows_apply(suite: &Suite, case: &Case, dialect: &str) -> bool {
    case.rows.as_ref().is_some_and(|r| {
        ENGINE_NAMES.contains(&dialect)
            && case.sql.contains_key(dialect)
            && !r.excepted.contains(dialect)
            && skip_reason(suite, case, dialect).is_empty()
    })
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Runs every text check SPEC.md defines for one case on one dialect.
#[allow(dead_code)]
pub fn run_unit(suite: &Suite, case: &Case, dialect: &str) -> UnitResult {
    run_unit_on(suite, case, dialect, None)
}

/// Runs every check SPEC.md defines for one case on one dialect: text,
/// parameters and errors, and, given an engine, rows.
pub fn run_unit_on(
    suite: &Suite,
    case: &Case,
    dialect: &str,
    engine: Option<&mut dyn Engine>,
) -> UnitResult {
    let mut unit = UnitResult {
        skip: skip_reason(suite, case, dialect),
        ..UnitResult::default()
    };
    if !unit.skip.is_empty() {
        return unit;
    }
    if !suite.environments.contains_key(&case.env) {
        unit.failures.push(format!(
            "environment {:?} is not in environments.yaml",
            case.env
        ));
        return unit;
    }
    let want_error = case.error_dialects.iter().any(|d| d == dialect);
    let want_sql = case.sql.get(dialect);
    let want_params_sql = case.params_sql.get(dialect);
    if want_error && (want_sql.is_some() || want_params_sql.is_some()) {
        unit.failures.push(format!(
            "malformed case: {dialect} is listed under error and under sql/params"
        ));
        return unit;
    }
    let options = build_options(suite, &case.env, claimed_dialect(dialect).unwrap());

    if want_error {
        check_error(&mut unit, case, &options);
        return unit;
    }
    let mut got_sql = None;
    let mut got_params = None;
    if let Some(want) = want_sql {
        match cel2sql::convert(&case.cel, &options) {
            Err(e) => unit.failures.push(format!(
                "sql: conversion failed: {}",
                one_line(&e.to_string())
            )),
            Ok(got) => {
                if &got != want {
                    unit.failures.push(format!(
                        "sql: text differs\n    want: {want}\n    got:  {got}"
                    ));
                }
                got_sql = Some(got);
            }
        }
    }
    if let Some(want) = want_params_sql {
        match cel2sql::convert_parameterized(&case.cel, &options) {
            Err(e) => unit.failures.push(format!(
                "params: conversion failed: {}",
                one_line(&e.to_string())
            )),
            Ok(got) => {
                if &got.sql != want {
                    unit.failures.push(format!(
                        "params: text differs\n    want: {want}\n    got:  {}",
                        got.sql
                    ));
                }
                let want_values: Vec<String> = case
                    .params_values
                    .iter()
                    .map(|(k, v)| describe_want(k, v))
                    .collect();
                let got_values: Vec<String> = got.params.iter().map(describe_got).collect();
                if want_values != got_values {
                    unit.failures.push(format!(
                        "params: values differ\n    want: {want_values:?}\n    got:  {got_values:?}"
                    ));
                }
                got_params = Some(got);
            }
        }
    }
    // rows: asserted on each engine listed under sql and not under
    // rows.except, with the SQL this library generated, and again with the
    // parameterized SQL and its values when the case has params there.
    unit.rows_applies = rows_apply(suite, case, dialect);
    let (Some(engine), Some(rows)) = (engine, case.rows.as_ref()) else {
        return unit;
    };
    if !unit.rows_applies {
        return unit;
    }
    if !suite.datasets.contains_key(&rows.dataset) {
        unit.failures.push(format!(
            "rows: dataset {:?} is not in fixtures/datasets.yaml",
            rows.dataset
        ));
        return unit;
    }
    if let Some(sql) = &got_sql {
        unit.rows_inline += 1;
        check_rows(&mut unit, engine, dialect, "rows", rows, sql, None);
    }
    if let Some(got) = &got_params {
        unit.rows_params += 1;
        check_rows(
            &mut unit,
            engine,
            dialect,
            "rows (parameterized)",
            rows,
            &got.sql,
            Some(&got.params),
        );
    }
    unit
}

/// The query a rows check runs: the generated condition, exactly as
/// generated, under `SELECT id FROM <dataset>`. On OpenSearch the index is
/// aliased to its own name, as the suite's own runner does, so that
/// `product.metadata.brand` reads field `metadata.brand`.
pub fn rows_query(dialect: &str, dataset: &str, condition: &str) -> String {
    if dialect == "opensearch" {
        format!("SELECT id FROM {dataset} AS {dataset} WHERE {condition}")
    } else {
        format!("SELECT id FROM {dataset} WHERE {condition}")
    }
}

fn check_rows(
    unit: &mut UnitResult,
    engine: &mut dyn Engine,
    dialect: &str,
    label: &str,
    rows: &Rows,
    condition: &str,
    params: Option<&[Value]>,
) {
    let query = rows_query(dialect, &rows.dataset, condition);
    match engine.query_ids(&query, params) {
        Err(e) => unit.failures.push(format!(
            "{label}: query failed: {}\n    query: {query}",
            one_line(&e)
        )),
        Ok(ids) => {
            let got: BTreeSet<i64> = ids.into_iter().collect();
            if got != rows.ids {
                unit.failures.push(format!(
                    "{label}: selected ids {got:?}, want {:?}\n    query: {query}",
                    rows.ids
                ));
            }
        }
    }
}

/// Conversion must fail, in both APIs, with the kind the case names. A parse
/// failure satisfies only `compile-error` or an absent kind.
fn check_error(unit: &mut UnitResult, case: &Case, options: &Options) {
    let kind = case.error_kind.as_str();
    let results: [(&str, Result<(), Error>); 2] = [
        ("convert", cel2sql::convert(&case.cel, options).map(|_| ())),
        (
            "convert_parameterized",
            cel2sql::convert_parameterized(&case.cel, options).map(|_| ()),
        ),
    ];
    for (api, result) in results {
        match result {
            Ok(()) => unit
                .failures
                .push(format!("error: {api} succeeded, want failure")),
            Err(Error::Parse(msg)) => {
                if !kind.is_empty() && kind != KIND_COMPILE_ERROR {
                    unit.failures.push(format!(
                        "error: want kind {kind}, but the expression failed to parse: {}",
                        one_line(&msg)
                    ));
                }
            }
            Err(e) => {
                if kind == KIND_COMPILE_ERROR {
                    unit.failures.push(format!(
                        "error: want a compile error, but this library has no type checker ({api} failed with {e})"
                    ));
                } else if KNOWN_KINDS.contains(&kind) && e.kind() != kind {
                    unit.failures.push(format!(
                        "error: {api} failed with {}, not kind {kind}",
                        one_line(&e.to_string())
                    ));
                }
            }
        }
    }
}

/// A suite parameter value as `<type>:<value>`.
pub fn describe_want(kind: &str, v: &Yaml) -> String {
    match kind {
        "string" => format!("string:{:?}", string(v)),
        "int" => format!("int:{}", v.as_i64().expect("int value")),
        "double" => format!("double:{:?}", v.as_f64().expect("double value")),
        "bool" => format!("bool:{}", v.as_bool().expect("bool value")),
        "bytes_hex" => format!("bytes_hex:{}", string(v).to_ascii_lowercase()),
        other => format!("unknown value type {other:?} in the suite"),
    }
}

/// A bound parameter in the same form, so type and value are both compared.
pub fn describe_got(v: &Value) -> String {
    match v {
        Value::Bool(b) => format!("bool:{b}"),
        Value::String(s) => format!("string:{s:?}"),
        Value::Int(i) => format!("int:{i}"),
        Value::Uint(u) => format!("int:{u}"),
        Value::Double(d) => format!("double:{d:?}"),
        Value::Bytes(b) => format!(
            "bytes_hex:{}",
            b.iter().map(|x| format!("{x:02x}")).collect::<String>()
        ),
    }
}

// ---------------------------------------------------------------------------
// The gaps rule
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Passed,
    ExpectedFail,
    Skipped,
    Failed,
}

/// Applies the gaps rule to one unit: a failure that is not listed fails; a
/// listed gap that passes fails ("stale gap"); a listed gap that fails is an
/// expected failure. A listed gap whose text passes and whose rows check
/// applies, but did not run, is neither confirmed nor stale, and is skipped.
/// Returns the outcome and, for a skip or failure, why.
pub fn finish(suite: &Suite, case: &Case, dialect: &str, unit: &UnitResult) -> (Outcome, String) {
    if !unit.skip.is_empty() {
        return (Outcome::Skipped, unit.skip.clone());
    }
    let gap = suite.gap_for(&case.id, dialect);
    match (unit.failures.is_empty(), gap) {
        (false, Some(_)) => (Outcome::ExpectedFail, String::new()),
        (false, None) => (
            Outcome::Failed,
            format!(
                "{} on {dialect} failed and is not listed in conformance/gaps.yaml:\n  {}",
                case.id,
                unit.failures.join("\n  ")
            ),
        ),
        (true, Some(_)) if unit.rows_applies && unit.rows_inline + unit.rows_params == 0 => (
            Outcome::Skipped,
            "listed in gaps.yaml; not verifiable without the rows check".into(),
        ),
        (true, Some(g)) => (
            Outcome::Failed,
            format!(
                "stale gap: {} on {dialect} is listed in conformance/gaps.yaml but passes; remove the entry (reason given: {})",
                case.id, g.reason
            ),
        ),
        (true, None) => (Outcome::Passed, String::new()),
    }
}

/// Mistakes in gaps.yaml that no single unit can report.
pub fn check_gaps_file(suite: &Suite) -> Vec<String> {
    let mut problems = Vec::new();
    let cases: BTreeMap<&str, &Case> = suite.cases.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut seen = BTreeSet::new();
    for gap in &suite.gaps {
        if gap.reason.is_empty() {
            problems.push(format!("gaps.yaml: {:?} has no reason", gap.id));
        }
        let Some(case) = cases.get(gap.id.as_str()) else {
            problems.push(format!(
                "gaps.yaml: {:?} is not a case in the suite; remove the entry",
                gap.id
            ));
            continue;
        };
        for dialect in &gap.dialects {
            if !DIALECT_NAMES.contains(&dialect.as_str()) {
                problems.push(format!(
                    "gaps.yaml: {:?} lists unknown dialect {dialect:?}",
                    gap.id
                ));
                continue;
            }
            let reason = skip_reason(suite, case, dialect);
            if !reason.is_empty() {
                problems.push(format!(
                    "gaps.yaml lists {} on {dialect}, but the case is not run there ({reason}); remove the entry",
                    gap.id
                ));
            }
        }
        let covered: Vec<&str> = DIALECT_NAMES
            .iter()
            .copied()
            .filter(|d| gap.covers(d) && skip_reason(suite, case, d).is_empty())
            .collect();
        if covered.is_empty() {
            problems.push(format!(
                "gaps.yaml: the entry for {:?} (dialects {:?}) matches no asserted case and dialect; remove it",
                gap.id, gap.dialects
            ));
        }
        for dialect in covered {
            if !seen.insert((gap.id.clone(), dialect)) {
                problems.push(format!(
                    "gaps.yaml: {} on {dialect} is listed more than once",
                    gap.id
                ));
            }
        }
    }
    problems
}
