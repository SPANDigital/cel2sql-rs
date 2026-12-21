//! The five engines the suite's rows checks run on.
//!
//! Each engine is one session: the fixture SQL sets the session time zone, so
//! SPEC.md requires the queries to run in the session that loaded the
//! fixtures. For the in-memory engines it is also the only connection that
//! sees the tables.
//!
//! The generated SQL is executed exactly as generated, placeholders included:
//! every driver is used in the mode that accepts the dialect's own
//! placeholder (`$1` for PostgreSQL and DuckDB, `?` for MySQL and SQLite), so
//! nothing is rewritten between the converter and the database.

use std::error::Error as StdError;
use std::time::{Duration, Instant};

use cel2sql::Value;
use serde_json::{Value as Json, json};

use crate::suite::{Engine, suite_dir};

pub type BoxError = Box<dyn StdError + Send + Sync>;

/// The name of the database the fixtures are loaded into, on the servers.
const DATABASE: &str = "conformance";

/// `fixtures/ddl/<engine>.sql`, one statement per line, as SPEC.md reads it:
/// blank lines and lines that begin with `--` are skipped. The file is UTF-8
/// and holds characters outside ASCII; it is split on `\n` only.
pub fn fixture_statements(engine: &str) -> Vec<String> {
    let path = suite_dir()
        .join("fixtures")
        .join("ddl")
        .join(format!("{engine}.sql"));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    text.split('\n')
        .filter(|l| !l.trim().is_empty() && !l.starts_with("--"))
        .map(str::to_string)
        .collect()
}

fn load_fixtures(
    engine: &str,
    mut run: impl FnMut(&str) -> Result<(), BoxError>,
) -> Result<(), BoxError> {
    for (n, statement) in fixture_statements(engine).iter().enumerate() {
        run(statement)
            .map_err(|e| format!("fixtures/ddl/{engine}.sql, statement {}: {e}", n + 1))?;
    }
    Ok(())
}

fn sorted(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// A session and the version of the engine behind it.
pub struct Session {
    pub version: String,
    pub engine: Box<dyn Engine>,
}

// ---------------------------------------------------------------------------
// SQLite (rusqlite, bundled)
// ---------------------------------------------------------------------------

struct Sqlite(rusqlite::Connection);

fn sqlite_value(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as V;
    match v {
        Value::Bool(b) => V::Integer(i64::from(*b)),
        Value::Int(i) => V::Integer(*i),
        Value::Uint(u) => V::Integer(i64::try_from(*u).expect("uint fits in i64")),
        Value::Double(d) => V::Real(*d),
        Value::String(s) => V::Text(s.clone()),
        Value::Bytes(b) => V::Blob(b.clone()),
    }
}

impl Engine for Sqlite {
    fn query_ids(&mut self, query: &str, params: Option<&[Value]>) -> Result<Vec<i64>, String> {
        let run = || -> rusqlite::Result<Vec<i64>> {
            let mut stmt = self.0.prepare(query)?;
            let values: Vec<_> = params
                .unwrap_or_default()
                .iter()
                .map(sqlite_value)
                .collect();
            let rows = stmt.query_map(rusqlite::params_from_iter(values), |r| r.get(0))?;
            rows.collect()
        };
        run().map(sorted).map_err(|e| e.to_string())
    }
}

pub fn open_sqlite() -> Result<Session, BoxError> {
    let conn = rusqlite::Connection::open_in_memory()?;
    load_fixtures("sqlite", |s| Ok(conn.execute_batch(s)?))?;
    let version: String = conn.query_row("SELECT sqlite_version()", [], |r| r.get(0))?;
    Ok(Session {
        version,
        engine: Box::new(Sqlite(conn)),
    })
}

// ---------------------------------------------------------------------------
// DuckDB (the duckdb crate, bundled)
// ---------------------------------------------------------------------------

struct DuckDb(duckdb::Connection);

fn duckdb_value(v: &Value) -> duckdb::types::Value {
    use duckdb::types::Value as V;
    match v {
        Value::Bool(b) => V::Boolean(*b),
        Value::Int(i) => V::BigInt(*i),
        Value::Uint(u) => V::UBigInt(*u),
        Value::Double(d) => V::Double(*d),
        Value::String(s) => V::Text(s.clone()),
        Value::Bytes(b) => V::Blob(b.clone()),
    }
}

impl Engine for DuckDb {
    fn query_ids(&mut self, query: &str, params: Option<&[Value]>) -> Result<Vec<i64>, String> {
        let run = || -> duckdb::Result<Vec<i64>> {
            let mut stmt = self.0.prepare(query)?;
            let values: Vec<_> = params
                .unwrap_or_default()
                .iter()
                .map(duckdb_value)
                .collect();
            let rows = stmt.query_map(duckdb::params_from_iter(values), |r| r.get(0))?;
            rows.collect()
        };
        run().map(sorted).map_err(|e| e.to_string())
    }
}

pub fn open_duckdb() -> Result<Session, BoxError> {
    let conn = duckdb::Connection::open_in_memory()?;
    load_fixtures("duckdb", |s| Ok(conn.execute_batch(s)?))?;
    let version: String = conn.query_row("SELECT version()", [], |r| r.get(0))?;
    Ok(Session {
        version,
        engine: Box::new(DuckDb(conn)),
    })
}

// ---------------------------------------------------------------------------
// PostgreSQL (the postgres crate)
// ---------------------------------------------------------------------------

/// A bound value. Numbers, booleans and bytes are declared with their own
/// type (`bigint`, `double precision`, `boolean`, `bytea`) and sent in
/// binary; a string is declared `unknown` and sent as text, so the server
/// infers its type from the context, as for a quoted literal.
#[derive(Debug)]
struct PgParam<'a>(&'a Value);

impl PgParam<'_> {
    fn declared(&self) -> postgres::types::Type {
        use postgres::types::Type;
        match self.0 {
            Value::Bool(_) => Type::BOOL,
            Value::Int(_) | Value::Uint(_) => Type::INT8,
            Value::Double(_) => Type::FLOAT8,
            Value::String(_) => Type::UNKNOWN,
            Value::Bytes(_) => Type::BYTEA,
        }
    }
}

impl postgres::types::ToSql for PgParam<'_> {
    fn to_sql(
        &self,
        ty: &postgres::types::Type,
        out: &mut bytes::BytesMut,
    ) -> Result<postgres::types::IsNull, BoxError> {
        use bytes::BufMut;
        if !matches!(self.0, Value::String(_)) && *ty != self.declared() {
            return Err(format!("{:?} bound as {ty}", self.0).into());
        }
        match self.0 {
            Value::Bool(b) => out.put_u8(u8::from(*b)),
            Value::Int(i) => out.put_i64(*i),
            Value::Uint(u) => out.put_i64(i64::try_from(*u)?),
            Value::Double(d) => out.put_f64(*d),
            Value::String(s) => out.put_slice(s.as_bytes()),
            Value::Bytes(b) => out.put_slice(b),
        }
        Ok(postgres::types::IsNull::No)
    }

    fn accepts(_: &postgres::types::Type) -> bool {
        true
    }

    fn encode_format(&self, _: &postgres::types::Type) -> postgres::types::Format {
        match self.0 {
            Value::String(_) => postgres::types::Format::Text,
            _ => postgres::types::Format::Binary,
        }
    }

    postgres::types::to_sql_checked!();
}

struct Postgres(postgres::Client);

fn pg_error(e: postgres::Error) -> String {
    match e.as_db_error() {
        Some(db) => format!("{}: {}", db.code().code(), db.message()),
        None => e.to_string(),
    }
}

impl Engine for Postgres {
    fn query_ids(&mut self, query: &str, params: Option<&[Value]>) -> Result<Vec<i64>, String> {
        let Some(params) = params.filter(|p| !p.is_empty()) else {
            // Inline SQL goes through the simple query protocol, untouched.
            let mut ids = Vec::new();
            for message in self.0.simple_query(query).map_err(pg_error)? {
                if let postgres::SimpleQueryMessage::Row(row) = message {
                    let id = row.get(0).ok_or("NULL id")?;
                    ids.push(id.parse::<i64>().map_err(|e| e.to_string())?);
                }
            }
            return Ok(sorted(ids));
        };
        let bound: Vec<PgParam> = params.iter().map(PgParam).collect();
        let types: Vec<_> = bound.iter().map(PgParam::declared).collect();
        let stmt = self.0.prepare_typed(query, &types).map_err(pg_error)?;
        let refs: Vec<&(dyn postgres::types::ToSql + Sync)> = bound
            .iter()
            .map(|p| p as &(dyn postgres::types::ToSql + Sync))
            .collect();
        let rows = self.0.query(&stmt, &refs).map_err(pg_error)?;
        Ok(sorted(rows.iter().map(|r| r.get::<_, i64>(0)).collect()))
    }
}

/// An empty database `conformance` on the server at `url` (a libpq
/// connection string or URL for a user that may create databases), with the
/// fixtures loaded.
pub fn open_postgresql(url: &str) -> Result<Session, BoxError> {
    let mut admin = postgres::Client::connect(url, postgres::NoTls)?;
    admin.batch_execute(&format!("DROP DATABASE IF EXISTS {DATABASE}"))?;
    admin.batch_execute(&format!("CREATE DATABASE {DATABASE}"))?;
    drop(admin);
    let mut config: postgres::Config = url.parse()?;
    config.dbname(DATABASE);
    let mut client = config.connect(postgres::NoTls)?;
    load_fixtures("postgresql", |s| Ok(client.batch_execute(s)?))?;
    let version: String = client.query_one("SHOW server_version", &[])?.get(0);
    Ok(Session {
        version,
        engine: Box::new(Postgres(client)),
    })
}

// ---------------------------------------------------------------------------
// MySQL (the mysql crate)
// ---------------------------------------------------------------------------

struct MySql(mysql::Conn);

fn mysql_value(v: &Value) -> mysql::Value {
    use mysql::Value as V;
    match v {
        Value::Bool(b) => V::Int(i64::from(*b)),
        Value::Int(i) => V::Int(*i),
        Value::Uint(u) => V::UInt(*u),
        Value::Double(d) => V::Double(*d),
        Value::String(s) => V::Bytes(s.as_bytes().to_vec()),
        Value::Bytes(b) => V::Bytes(b.clone()),
    }
}

impl Engine for MySql {
    fn query_ids(&mut self, query: &str, params: Option<&[Value]>) -> Result<Vec<i64>, String> {
        use mysql::prelude::Queryable;
        let ids: Result<Vec<i64>, mysql::Error> = match params.filter(|p| !p.is_empty()) {
            // Inline SQL goes through the text protocol, untouched.
            None => self.0.query(query),
            // Bound values: a server-side prepared statement (binary protocol).
            Some(p) => self.0.exec(
                query,
                mysql::Params::Positional(p.iter().map(mysql_value).collect()),
            ),
        };
        ids.map(sorted).map_err(|e| e.to_string())
    }
}

/// An empty database `conformance` on the server at `url`
/// (`mysql://user:password@host:port/`, a user that may create databases),
/// with the fixtures loaded.
pub fn open_mysql(url: &str) -> Result<Session, BoxError> {
    use mysql::prelude::Queryable;
    let opts = mysql::Opts::from_url(url)?;
    let mut conn = mysql::Conn::new(opts)?;
    for statement in [
        // The fixtures hold characters outside ASCII; SPEC.md requires utf8mb4.
        "SET NAMES utf8mb4 COLLATE utf8mb4_0900_ai_ci".to_string(),
        format!("DROP DATABASE IF EXISTS {DATABASE}"),
        format!("CREATE DATABASE {DATABASE} CHARACTER SET utf8mb4"),
        format!("USE {DATABASE}"),
    ] {
        conn.query_drop(statement)?;
    }
    load_fixtures("mysql", |s| Ok(conn.query_drop(s)?))?;
    let version: String = conn.query_first("SELECT VERSION()")?.unwrap_or_default();
    Ok(Session {
        version,
        engine: Box::new(MySql(conn)),
    })
}

// ---------------------------------------------------------------------------
// OpenSearch: no SQL DDL. Each dataset is an index created from
// fixtures/opensearch/<dataset>.json and filled from <dataset>.ndjson, and
// queries go through the SQL plugin (POST /_plugins/_sql?format=jdbc), as the
// suite's own runner does.
// ---------------------------------------------------------------------------

struct OpenSearch {
    url: String,
    http: reqwest::blocking::Client,
    /// The node's persistent script compilation limit before the run raised
    /// it (`Json::Null` when unset), restored on drop; `None` when the limit
    /// was not raised.
    saved_script_limit: Option<Json>,
}

/// The cluster setting the run raises, see `open_opensearch`.
const SCRIPT_LIMIT: &str = "script.context.filter.max_compilations_rate";

impl Drop for OpenSearch {
    /// Puts the node's script compilation limit back as it was, whether the
    /// run passed, failed or panicked.
    fn drop(&mut self) {
        let Some(previous) = self.saved_script_limit.take() else {
            return;
        };
        if let Err(e) = self.json(
            reqwest::Method::PUT,
            "/_cluster/settings",
            &json!({"persistent": {SCRIPT_LIMIT: previous}}),
            &[200],
        ) {
            eprintln!("rows: restoring {SCRIPT_LIMIT} on {}: {e}", self.url);
        }
    }
}

impl OpenSearch {
    fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<(Vec<u8>, &str)>,
        ok: &[u16],
    ) -> Result<Json, String> {
        let mut req = self
            .http
            .request(method.clone(), format!("{}{path}", self.url));
        if let Some((bytes, content_type)) = body {
            req = req.header("Content-Type", content_type).body(bytes);
        }
        let resp = req.send().map_err(|e| format!("{method} {path}: {e}"))?;
        let status = resp.status().as_u16();
        let text = resp.text().map_err(|e| e.to_string())?;
        if !ok.contains(&status) {
            return Err(format!(
                "{method} {path}: {status} {}",
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            ));
        }
        if text.is_empty() {
            return Ok(Json::Null);
        }
        serde_json::from_str(&text).map_err(|e| format!("{method} {path}: {e}: {text}"))
    }

    fn json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &Json,
        ok: &[u16],
    ) -> Result<Json, String> {
        self.request(
            method,
            path,
            Some((serde_json::to_vec(body).unwrap(), "application/json")),
            ok,
        )
    }
}

/// A bound value as an entry of the SQL plugin's `parameters` array.
fn opensearch_param(v: &Value) -> Result<Json, String> {
    Ok(match v {
        Value::Bool(b) => json!({"type": "boolean", "value": b}),
        Value::Int(i) => json!({"type": "long", "value": i}),
        Value::Uint(u) => json!({"type": "long", "value": u}),
        Value::Double(d) => json!({"type": "double", "value": d}),
        Value::String(s) => json!({"type": "string", "value": s}),
        Value::Bytes(_) => return Err("no OpenSearch parameter type for bytes".into()),
    })
}

impl Engine for OpenSearch {
    fn query_ids(&mut self, query: &str, params: Option<&[Value]>) -> Result<Vec<i64>, String> {
        let mut body = json!({ "query": query });
        if let Some(p) = params.filter(|p| !p.is_empty()) {
            body["parameters"] =
                Json::Array(p.iter().map(opensearch_param).collect::<Result<_, _>>()?);
        }
        let result = self.json(
            reqwest::Method::POST,
            "/_plugins/_sql?format=jdbc",
            &body,
            &[200, 400, 500, 503],
        )?;
        let Some(rows) = result.get("datarows").and_then(Json::as_array) else {
            let error = result.get("error").unwrap_or(&result);
            let error = match error {
                Json::Object(e) => format!(
                    "{}: {}: {}",
                    e.get("type").unwrap_or(&Json::Null),
                    e.get("reason").unwrap_or(&Json::Null),
                    e.get("details").unwrap_or(&Json::Null)
                ),
                other => other.to_string(),
            };
            return Err(error);
        };
        if result.get("error").is_some() {
            return Err(result["error"].to_string());
        }
        // SPEC.md ("OpenSearch") requires the plugin's current engine. Asked
        // to explain a query, the current engine answers with its plan under
        // "root"; the legacy engine with the search request it sends.
        let plan = self.json(
            reqwest::Method::POST,
            "/_plugins/_sql/_explain",
            &body,
            &[200],
        )?;
        if plan.get("root").is_none() {
            return Err("the query runs on the SQL plugin's legacy engine only".into());
        }
        let ids = rows
            .iter()
            .map(|r| {
                r.get(0)
                    .and_then(Json::as_i64)
                    .ok_or(format!("bad row {r}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(sorted(ids))
    }
}

/// The fixtures loaded into the OpenSearch node at `url`; its indices for
/// the suite's datasets are replaced.
pub fn open_opensearch(url: &str) -> Result<Session, BoxError> {
    use reqwest::Method;
    let mut os = OpenSearch {
        url: url.trim_end_matches('/').to_string(),
        http: reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()?,
        saved_script_limit: None,
    };
    // The plugin runs each condition it cannot turn into a query as a new
    // script; the default limit (75 every 5 minutes) is less than the cases
    // need. The node may be one the run does not own
    // (`CEL2SQL_RS_OPENSEARCH_URL`), so the previous persistent value is
    // saved first and restored when the session is dropped (see `Drop`).
    let current = os.request(
        Method::GET,
        "/_cluster/settings?flat_settings=true",
        None,
        &[200],
    )?;
    os.saved_script_limit = Some(
        current["persistent"]
            .get(SCRIPT_LIMIT)
            .cloned()
            .unwrap_or(Json::Null),
    );
    os.json(
        Method::PUT,
        "/_cluster/settings",
        &json!({"persistent": {SCRIPT_LIMIT: "10000/1m"}}),
        &[200],
    )?;
    let dir = suite_dir().join("fixtures").join("opensearch");
    let mut files: Vec<_> = std::fs::read_dir(&dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    files.retain(|p| p.extension().is_some_and(|x| x == "json"));
    files.sort();
    for mapping in files {
        let index = mapping.file_stem().unwrap().to_string_lossy().to_string();
        os.request(Method::DELETE, &format!("/{index}"), None, &[200, 404])?;
        os.request(
            Method::PUT,
            &format!("/{index}"),
            Some((std::fs::read(&mapping)?, "application/json")),
            &[200],
        )?;
        let docs = std::fs::read(mapping.with_extension("ndjson"))?;
        let result = os.request(
            Method::POST,
            "/_bulk?refresh=true",
            Some((docs, "application/x-ndjson")),
            &[200],
        )?;
        if result.get("errors").and_then(Json::as_bool) != Some(false) {
            return Err(format!("fixtures/opensearch/{index}.ndjson: bulk load failed").into());
        }
    }
    let version = os.request(Method::GET, "/", None, &[200])?["version"]["number"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    Ok(Session {
        version,
        engine: Box::new(os),
    })
}

/// Waits for the node at `url` to report a yellow or green cluster.
pub fn wait_for_opensearch(url: &str, limit: Duration) -> Result<(), BoxError> {
    let http = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let deadline = Instant::now() + limit;
    loop {
        let health = format!("{url}/_cluster/health?wait_for_status=yellow&timeout=1s");
        if http
            .get(&health)
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("OpenSearch at {url} was not healthy within {limit:?}").into());
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}
